//! Expression nesting boundaries, measured against live SQL Server 2022 and
//! 2025 and Microsoft `ScriptDom` (see README.md). Each case re-runs this test
//! binary and runs the whole pipeline (parse, visit, clone, compare, generate,
//! reparse, drop) on a 2 MiB thread, so a stack overflow aborts only that child.

use std::process::Command;
use tsql_api::{walk_script, AstVisitor, EngineError, Generator, Lexer, Parser};
use tsql_engine::{HandwrittenGenerator, HandwrittenParser};
use tsql_lexer::TsqlLexer;
use tsql_model::{Dialect, Expression, Source, SqlServerVersion, Statement};

/// Must match `MAX_EXPRESSION_NESTING` in the parser.
const CEILING: usize = 4096;
/// Must match `MAX_SUBQUERY_NESTING` in the parser.
const SUBQUERY_CEILING: usize = 1024;
const STACK_BYTES: usize = 2 * 1024 * 1024;
const CHAIN: usize = 100_000;

/// Deepest nesting SQL Server 2022 and 2025 both accepted in PARSEONLY mode,
/// except `chain` (26945 on 2022, 27567 on 2025) and `case` (error 125 above 10).
const SHAPES: &[(&str, usize)] = &[
    ("paren", 1015),
    ("function", 1013),
    ("cast", 1011),
    ("unary", 1015),
    ("not", 1006),
    ("subquery", 168),
    ("exists", 83),
    ("in", 83),
    ("case", 10),
    ("chain", 27567),
    ("and", 27567),
    ("collate", 27567),
];

fn is_subquery(shape: &str) -> bool {
    matches!(shape, "subquery" | "exists" | "in")
}

/// Left-nested sequences are built iteratively and do not consume the budget.
/// `CASE` has no SQL Server-style limit but each level still consumes budget.
fn is_unbudgeted(shape: &str) -> bool {
    matches!(shape, "chain" | "and" | "collate")
}

#[derive(Default)]
struct ExpressionCount(usize);

impl AstVisitor for ExpressionCount {
    fn visit_expression(&mut self, _: &Expression) {
        self.0 += 1;
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Expect {
    Accepted,
    Rejected,
    Either,
}

fn cases() -> Vec<(&'static str, usize, Expect)> {
    let mut cases = Vec::new();
    for &(shape, server_max) in SHAPES {
        let mut add = |depth: usize, expect: Expect| cases.push((shape, depth, expect));
        add(1, Expect::Accepted);
        add(server_max, Expect::Accepted);
        add(server_max + 1, Expect::Accepted);
        if shape == "case" {
            add(64, Expect::Accepted);
            add(CEILING / 2, Expect::Accepted);
            add(CEILING, Expect::Either);
            add(CEILING * 2, Expect::Rejected);
        } else if is_unbudgeted(shape) {
            add(CHAIN, Expect::Accepted);
        } else if is_subquery(shape) {
            add(SUBQUERY_CEILING, Expect::Accepted);
            add(SUBQUERY_CEILING + 1, Expect::Rejected);
            add(CEILING, Expect::Rejected);
            add(CEILING + 1, Expect::Rejected);
        } else {
            add(CEILING / 2, Expect::Accepted);
            add(CEILING - 1, Expect::Either);
            add(CEILING, Expect::Either);
            add(CEILING + 1, Expect::Rejected);
            add(CEILING * 2, Expect::Rejected);
        }
    }
    cases.push(("paren", CEILING, Expect::Accepted));
    cases.push(("paren", CEILING + 1, Expect::Rejected));
    cases
}

#[test]
fn nesting_matches_sql_server_and_never_overflows_a_two_mebibyte_stack() {
    if let Ok(case) = std::env::var("TSQL_EXPRESSION_DEPTH_CASE") {
        let mut parts = case.split(':');
        let shape = parts.next().expect("shape").to_owned();
        let depth: usize = parts.next().expect("depth").parse().expect("numeric depth");
        let expect = match parts.next() {
            Some("accepted") => Expect::Accepted,
            Some("rejected") => Expect::Rejected,
            _ => Expect::Either,
        };
        std::thread::Builder::new()
            .stack_size(STACK_BYTES)
            .spawn(move || check_depth(&shape, depth, expect))
            .expect("spawn 2 MiB thread")
            .join()
            .expect("pipeline completes on a 2 MiB stack");
        return;
    }

    for (shape, depth, expect) in cases() {
        let tag = match expect {
            Expect::Accepted => "accepted",
            Expect::Rejected => "rejected",
            Expect::Either => "either",
        };
        let output = Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "nesting_matches_sql_server_and_never_overflows_a_two_mebibyte_stack",
                "--nocapture",
            ])
            .env(
                "TSQL_EXPRESSION_DEPTH_CASE",
                format!("{shape}:{depth}:{tag}"),
            )
            .env_remove("RUST_MIN_STACK")
            .output()
            .expect("run isolated recursion test");
        assert!(
            output.status.success(),
            "{shape} depth {depth}: {}\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            if line.starts_with("peak ") {
                println!("{shape}:{depth} {line}");
            }
        }
    }
}

fn sql_for(shape: &str, depth: usize) -> String {
    match shape {
        "paren" => format!("SELECT {}1{}", "(".repeat(depth), ")".repeat(depth)),
        "function" => format!("SELECT {}1{}", "ABS(".repeat(depth), ")".repeat(depth)),
        "cast" => format!(
            "SELECT {}1{}",
            "CAST(".repeat(depth),
            " AS int)".repeat(depth)
        ),
        "unary" => format!("SELECT {}1", "- ".repeat(depth)),
        "not" => format!("SELECT 1 WHERE {}1 = 1", "NOT ".repeat(depth)),
        "subquery" => format!("SELECT {}1{}", "(SELECT ".repeat(depth), ")".repeat(depth)),
        "exists" => format!(
            "SELECT 1 WHERE {}1 = 1{}",
            "EXISTS (SELECT 1 WHERE ".repeat(depth),
            ")".repeat(depth)
        ),
        "in" => format!(
            "SELECT 1 WHERE {}1 = 1{}",
            "1 IN (SELECT 1 WHERE ".repeat(depth),
            ")".repeat(depth)
        ),
        "case" => format!(
            "SELECT {}1{}",
            "CASE WHEN 1 = 1 THEN ".repeat(depth),
            " END".repeat(depth)
        ),
        "chain" => format!("SELECT 1{}", "+1".repeat(depth)),
        "and" => format!("SELECT 1 WHERE 1 = 1{}", " AND 1 = 1".repeat(depth)),
        "collate" => format!("SELECT 1{}", " COLLATE Latin1_General_CI_AS".repeat(depth)),
        _ => panic!("unknown expression shape"),
    }
}

/// Peak thread count and resident/virtual memory of this process (Linux only).
fn peak(label: &str) -> usize {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    let field = |name: &str| -> usize {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|value| value.parse().ok())
            .unwrap_or(0)
    };
    let threads = field("Threads:");
    println!(
        "peak {label}: threads={threads} vm_peak_kb={} vm_hwm_kb={} hop_threads_spawned={}",
        field("VmPeak:"),
        field("VmHWM:"),
        tsql_model::stack::segments_spawned()
    );
    threads
}

fn check_depth(shape: &str, depth: usize, expect: Expect) {
    let sql = sql_for(shape, depth);
    let mut max_threads = 0;
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let source = Source::new("recursion", "recursion.sql", sql.as_str());
        let dialect = Dialect::sql_server(version);
        let parse = || {
            HandwrittenParser.parse(&source, &dialect, TsqlLexer.lex(&source, &dialect).unwrap())
        };
        let result = parse();
        let output = match result {
            Err(error) => {
                assert!(
                    expect != Expect::Accepted,
                    "{shape} depth {depth}: {error:?}"
                );
                assert_eq!(error, parse().expect_err("repeated parse is deterministic"));
                let EngineError::InvalidInput(message) = error else {
                    panic!("expected explicit nesting-limit error");
                };
                let rest = message
                    .strip_prefix(&format!(
                        "expression nesting limit exceeded (maximum depth {CEILING}) at byte "
                    ))
                    .or_else(|| {
                        message.strip_prefix(&format!(
                            "subquery nesting limit exceeded (maximum depth {SUBQUERY_CEILING}) at byte "
                        ))
                    })
                    .expect("stable limit error");
                let byte = rest.parse::<usize>().expect("byte offset");
                assert!(byte < sql.len() && sql.is_char_boundary(byte));
                continue;
            }
            Ok(output) => output,
        };
        assert!(
            expect != Expect::Rejected,
            "{shape} depth {depth} was accepted"
        );
        assert_eq!(output.diagnostics, [], "{shape} depth {depth}");
        let Statement::Select(select) = &output.script.batches[0].statements[0] else {
            panic!("expected SELECT");
        };
        assert_eq!(select.span.end, sql.len());
        max_threads = max_threads.max(peak("after parse"));

        let mut counter = ExpressionCount::default();
        walk_script(&mut counter, &output.script);
        assert!(counter.0 > depth, "complete AST retained");

        let copy = output.script.clone();
        assert!(copy == output.script, "clone equals original");
        drop(copy);
        max_threads = max_threads.max(peak("after clone"));

        let generated = HandwrittenGenerator
            .generate(&output.script, &dialect)
            .expect("bounded AST generates");
        let generated_source = Source::new("generated", "generated.sql", generated.as_str());
        let reparsed = HandwrittenParser
            .parse(
                &generated_source,
                &dialect,
                TsqlLexer.lex(&generated_source, &dialect).unwrap(),
            )
            .expect("generated expression parses");
        assert_eq!(reparsed.diagnostics, []);
        drop(reparsed);
        max_threads = max_threads.max(peak("after generate"));
        drop(output);
    }
    max_threads = max_threads.max(peak("end"));
    // Test harness main thread, test runner thread, this 2 MiB thread and at
    // most a handful of scoped stack-growth threads.
    assert!(max_threads <= 8, "bounded thread count: {max_threads}");
}
