# T-SQL parser workspace

This workspace is the original, contract-first bootstrap for a T-SQL lexer/parser.
It includes an original, handwritten source-safe lexer and dependency injection
for every stage. The default engine composes the concrete lexer with a Pratt
parser that handles the first handwritten grammar slice:

- number, string, and `NULL` literals;
- identifiers and multipart name references;
- unary `+`, `-`, `~`, and `NOT`;
- arithmetic, comparison, `AND`, and `OR` binary expressions;
- parenthesized expressions; and
- one `SELECT` with select-list expressions and optional `FROM`, `WHERE`,
  `ORDER BY`, and trailing semicolon.

Syntax outside that slice returns an explicit unsupported error or a deterministic
recovery diagnostic; it is never represented by a fabricated `Unknown` node.

## Layout

- `tsql-model`: value contracts for sources, spans, tokens/trivia, diagnostics,
  dialects, and a minimal AST;
- `tsql-api`: lexer, parser, generator, and visitor interfaces;
- `tsql-lexer`: default UTF-8-safe lexer with exact source and trivia retention;
- `tsql-engine`: plugin composition, explicit unsupported defaults, and the
  handwritten Pratt parser;
- `tsql-facade`: stable public facade and re-exports;
- `tsql-differential`: normalized, versioned compatibility-snapshot contracts;
- `tsql-parser-cli`: executable smoke flow for the unsupported default.

See [PLAN.md](PLAN.md) for the staged implementation, fidelity policy, provenance
workflow, and CI gates.

## Validate

```bash
cargo fmt --manifest-path tsql-parser/Cargo.toml --check
cargo clippy --manifest-path tsql-parser/Cargo.toml --all-targets --all-features -- -D warnings
cargo test --manifest-path tsql-parser/Cargo.toml --all-targets
```

Measure source coverage with [cargo-llvm-cov](https://crates.io/crates/cargo-llvm-cov):

```bash
rustup toolchain install nightly --component llvm-tools-preview
cargo install cargo-llvm-cov --locked
python3 tsql-parser/scripts/coverage.py
# Once all maintained crates are at the target:
python3 tsql-parser/scripts/coverage.py --enforce --target 95
```

Coverage intentionally uses nightly LLVM branch instrumentation; the ordinary
build, lint, and test gates remain on stable. The report is written to
`tsql-parser/target/coverage/coverage-summary.md` with exact per-crate line,
region, and branch counts. Integration-test files and `*_tests.rs` are explicitly
classified as test-only; generated and intentionally untestable production files
are reported separately. No production directory is broadly ignored.

Run the parser smoke flow from this workspace:

```bash
cargo run --manifest-path tsql-parser/Cargo.toml -p tsql-parser-cli -- "SELECT 1;"
```

It parses the supported `SELECT` slice and exits successfully. Syntax outside the
slice still returns an explicit unsupported error; consumers can use
`TsqlParser::with_plugins` to replace either stage.

Verify the committed, reviewed corpus independently of parser plugins:

```bash
cargo run --manifest-path tsql-parser/Cargo.toml -p tsql-parser-cli -- \
  verify tsql-parser/conformance/manifest.json
```

The corpus loader is deterministic and fails closed on malformed or unknown JSON,
unsafe paths, schema/profile mismatches, duplicate cases, source or observation
hash drift, and missing license/privacy/IP approval. Each manifest identifies
the original or approved provenance class, dialect, expected acceptance, content
hash, and frozen normalized snapshot. The committed SQL and JSON files are the
only public CI inputs; no external implementation, source tree, service, tool,
credential, or runtime is required by this harness. Corpus files are forced to
LF by `.gitattributes` so byte spans and hashes are stable across checkouts.

Library consumers can implement `Subject` for normalized parser comparisons or
`FixtureImporter` for reviewed SQL-only package producers. Both boundaries
operate on public Rust values and files only. `RoundTripSubject` defines the
future AST round-trip, diagnostic-equivalence, and formatting-idempotence
contract; the bootstrap marks generation unsupported rather than fabricating
results.
