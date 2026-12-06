use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use tsql_fuzz::{benchmark, run_fuzz, FuzzConfig};

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    match arguments.first().map(String::as_str) {
        Some("fuzz") => fuzz(&arguments[1..]),
        Some("benchmark") => run_benchmark(&arguments[1..]),
        _ => usage(),
    }
}

fn fuzz(arguments: &[String]) -> ExitCode {
    let mut seed = 0xC0FF_EE01;
    let mut iterations = 500;
    let mut max_input_bytes = 4096;
    let mut max_runtime_ms = 5_000;
    let mut reproduction_dir = PathBuf::from("target/fuzz-reproductions");
    let mut index = 0;
    while index < arguments.len() {
        let value = arguments.get(index + 1);
        match (arguments[index].as_str(), value) {
            ("--seed", Some(value)) => seed = parse_u64("seed", value),
            ("--iterations", Some(value)) => iterations = parse_usize("iterations", value),
            ("--max-input-bytes", Some(value)) => {
                max_input_bytes = parse_usize("max input bytes", value);
            }
            ("--max-runtime-ms", Some(value)) => {
                max_runtime_ms = parse_u64("max runtime ms", value);
            }
            ("--reproduction-dir", Some(value)) => {
                reproduction_dir = PathBuf::from(value);
            }
            _ => return usage(),
        }
        index += 2;
    }

    match run_fuzz(
        FuzzConfig {
            seed,
            iterations,
            max_input_bytes,
            max_runtime: Duration::from_millis(max_runtime_ms),
        },
        &reproduction_dir,
    ) {
        Ok(summary) => {
            println!(
                "{{\"seed\":{},\"iterations\":{},\"mutations\":{},\"elapsed_ms\":{},\"max_input_bytes\":{}}}",
                summary.seed,
                summary.iterations,
                summary.mutations,
                summary.elapsed_ms,
                max_input_bytes
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("fuzz failure: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run_benchmark(arguments: &[String]) -> ExitCode {
    let Some(path) = option(arguments, "--file") else {
        return usage();
    };
    let iterations =
        option(arguments, "--iterations").map_or(1_000, |value| parse_usize("iterations", value));
    let minimum_runtime = option(arguments, "--minimum-runtime-ms")
        .map_or(0, |value| parse_u64("minimum runtime ms", value));
    match fs::read(Path::new(path)) {
        Ok(input) => match benchmark(
            &input,
            iterations,
            std::time::Duration::from_millis(minimum_runtime),
        ) {
            Ok(report) => {
                println!("{report}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        },
        Err(error) => {
            eprintln!(
                "read benchmark fixture {}: {error}",
                Path::new(path).display()
            );
            ExitCode::FAILURE
        }
    }
}

fn option<'a>(arguments: &'a [String], name: &str) -> Option<&'a str> {
    arguments
        .iter()
        .position(|argument| argument == name)
        .and_then(|index| arguments.get(index + 1))
        .map(String::as_str)
}

fn parse_u64(label: &str, value: &str) -> u64 {
    value
        .parse()
        .unwrap_or_else(|_| panic!("invalid {label}: {value}"))
}

fn parse_usize(label: &str, value: &str) -> usize {
    value
        .parse()
        .unwrap_or_else(|_| panic!("invalid {label}: {value}"))
}

fn usage() -> ExitCode {
    eprintln!(
        "usage:\n  tsql-fuzz fuzz [--seed U64] [--iterations N] [--max-input-bytes N] \
         [--max-runtime-ms N] [--reproduction-dir PATH]\n  tsql-fuzz benchmark --file PATH \
         [--iterations N] [--minimum-runtime-ms N]"
    );
    ExitCode::from(2)
}
