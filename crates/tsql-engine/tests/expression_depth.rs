//! Expression nesting boundaries, measured against live SQL Server 2022 and
//! 2025 and Microsoft `ScriptDom` (see README.md). Each case re-runs this test
//! binary so the parse happens on an ordinary default-sized test thread and a
//! stack overflow aborts only that child process.

use std::process::Command;
use tsql_api::{walk_script, AstVisitor, EngineError, Generator, Lexer, Parser};
use tsql_engine::{HandwrittenGenerator, HandwrittenParser};
use tsql_lexer::TsqlLexer;
use tsql_model::{Dialect, Expression, Source, SqlServerVersion, Statement};

/// Must match `MAX_EXPRESSION_NESTING` in the parser.
const CEILING: usize = 4096;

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
];

#[derive(Default)]
struct ExpressionCount(usize);

impl AstVisitor for ExpressionCount {
    fn visit_expression(&mut self, _: &Expression) {
        self.0 += 1;
    }
}

#[test]
fn nesting_matches_sql_server_and_never_overflows_the_default_stack() {
    if let Ok(case) = std::env::var("TSQL_EXPRESSION_DEPTH_CASE") {
        let (shape, depth) = case.split_once(':').expect("shape:depth");
        check_depth(shape, depth.parse().expect("numeric depth"));
        return;
    }

    for &(shape, server_max) in SHAPES {
        let mut depths = vec![1, 8, server_max, server_max + 1];
        if shape == "chain" || shape == "and" {
            depths.push(30_000);
        } else if shape == "case" {
            depths.push(64);
        } else {
            depths.extend([CEILING / 2, CEILING * 2]);
        }
        for depth in depths {
            let output = Command::new(std::env::current_exe().expect("test executable"))
                .args([
                    "--exact",
                    "nesting_matches_sql_server_and_never_overflows_the_default_stack",
                    "--nocapture",
                ])
                .env("TSQL_EXPRESSION_DEPTH_CASE", format!("{shape}:{depth}"))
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
        _ => panic!("unknown expression shape"),
    }
}

fn check_depth(shape: &str, depth: usize) {
    let sql = sql_for(shape, depth);
    // `chain` and `and` are left-nested operator sequences, which the parser
    // builds iteratively without consuming the nesting budget.
    let budgeted = !matches!(shape, "chain" | "and" | "case");
    let over_ceiling = budgeted && depth > CEILING;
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
        if over_ceiling {
            let error = result.expect_err("over-ceiling expression is rejected");
            assert_eq!(error, parse().expect_err("repeated parse is deterministic"));
            let EngineError::InvalidInput(message) = error else {
                panic!("expected explicit nesting-limit error");
            };
            let byte = message
                .strip_prefix(&format!(
                    "expression nesting limit exceeded (maximum depth {CEILING}) at byte "
                ))
                .expect("stable limit error")
                .parse::<usize>()
                .expect("byte offset");
            assert!(byte < sql.len() && sql.is_char_boundary(byte));
            continue;
        }

        let output = result.expect("accepted depth parses on the default test stack");
        assert_eq!(output.diagnostics, [], "{shape} depth {depth}");
        let Statement::Select(select) = &output.script.batches[0].statements[0] else {
            panic!("expected SELECT");
        };
        assert_eq!(select.span.end, sql.len());
        if depth <= 16 {
            let mut counter = ExpressionCount::default();
            walk_script(&mut counter, &output.script);
            assert!(counter.0 > depth, "complete AST retained");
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
        }
        // AST Drop is recursive; release very long operator chains on a roomy stack.
        std::thread::Builder::new()
            .stack_size(256 * 1024 * 1024)
            .spawn(move || drop(output))
            .expect("spawn drop thread")
            .join()
            .expect("drop thread");
    }
}
