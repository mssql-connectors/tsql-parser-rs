use std::process::Command;
use tsql_api::{walk_script, AstVisitor, EngineError, Generator, Lexer, Parser};
use tsql_engine::{HandwrittenGenerator, HandwrittenParser};
use tsql_lexer::TsqlLexer;
use tsql_model::{Dialect, Expression, Source, SqlServerVersion, Statement};

#[derive(Default)]
struct ExpressionCount(usize);

impl AstVisitor for ExpressionCount {
    fn visit_expression(&mut self, _: &Expression) {
        self.0 += 1;
    }
}

#[test]
fn recursive_expression_budget_is_resource_safe() {
    if let Ok(case) = std::env::var("TSQL_EXPRESSION_DEPTH_CASE") {
        let (shape, depth) = case.split_once(':').expect("shape:depth");
        check_depth(shape, depth.parse().expect("numeric depth"));
        return;
    }

    for shape in [
        "subquery",
        "parentheses",
        "function",
        "unary",
        "cast",
        "convert",
        "mixed",
        "exists",
        "in",
    ] {
        for depth in [63, 0, 7, 8, 9, 15, 16, 17, 128] {
            let output = Command::new(std::env::current_exe().expect("test executable"))
                .args([
                    "--exact",
                    "recursive_expression_budget_is_resource_safe",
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

fn check_depth(shape: &str, depth: usize) {
    let (open, close, limit, expression_count) = match shape {
        "subquery" => ("(SELECT ", ")", 16, depth + 1),
        "parentheses" => ("(", ")", 16, depth + 1),
        "function" => ("ABS(", ")", 16, depth + 1),
        "unary" => ("+", "", 16, depth + 1),
        "cast" => ("CAST(", " AS int)", 16, depth + 1),
        "convert" => ("CONVERT(int, ", ")", 16, depth + 1),
        "mixed" => ("(SELECT ABS(", "))", 8, 2 * depth + 1),
        "exists" | "in" => ("", "", 15, 0),
        _ => panic!("unknown expression shape"),
    };
    let sql = match shape {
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
        _ => format!("SELECT {}1{}", open.repeat(depth), close.repeat(depth)),
    };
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
        if depth <= limit {
            let output = result.expect("within-budget expression parses on the default test stack");
            assert_eq!(output.diagnostics, [], "{shape} depth {depth}");
            let Statement::Select(select) = &output.script.batches[0].statements[0] else {
                panic!("expected SELECT");
            };
            assert_eq!(select.span.end, sql.len());
            if expression_count != 0 {
                assert_eq!(
                    &sql[select.items[0].expression.span().start
                        ..select.items[0].expression.span().end],
                    &sql[7..]
                );
                let mut counter = ExpressionCount::default();
                walk_script(&mut counter, &output.script);
                assert_eq!(counter.0, expression_count, "complete AST retained");
            }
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
        } else {
            let error = result.expect_err("over-budget expression is rejected");
            let repeated = parse().expect_err("repeated parse has the same limit");
            assert_eq!(error, repeated);
            let EngineError::InvalidInput(message) = error else {
                panic!("expected explicit nesting-limit error");
            };
            let byte = message
                .strip_prefix("expression nesting limit exceeded (maximum depth 16) at byte ")
                .expect("stable limit error")
                .parse::<usize>()
                .expect("byte offset");
            assert!(byte < sql.len() && sql.is_char_boundary(byte));
        }
    }
}
