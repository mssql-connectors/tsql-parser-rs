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

Run the parser smoke flow from this workspace:

```bash
cargo run --manifest-path tsql-parser/Cargo.toml -p tsql-parser-cli -- "SELECT 1;"
```

It parses the supported `SELECT` slice and exits successfully. Syntax outside the
slice still returns an explicit unsupported error; consumers can use
`TsqlParser::with_plugins` to replace either stage.

Public conformance runs consume only SQL-only fixtures and sanitized normalized
snapshots committed to this repository after license, privacy, and provenance
review. External tooling and source trees are not build or test dependencies.
