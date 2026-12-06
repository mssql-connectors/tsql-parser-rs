# T-SQL parser workspace

This workspace is the original, contract-first bootstrap for a T-SQL lexer/parser.
It includes an original, handwritten source-safe lexer and dependency injection
for the remaining stages. Parsing still deliberately has no production grammar:
the default engine lexes input and then returns an explicit parser unsupported
error instead of inventing a result.

## Layout

- `tsql-model`: value contracts for sources, spans, tokens/trivia, diagnostics,
  dialects, and a minimal AST;
- `tsql-api`: lexer, parser, generator, and visitor interfaces;
- `tsql-lexer`: default UTF-8-safe lexer with exact source and trivia retention;
- `tsql-engine`: plugin composition and explicit unsupported implementations;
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

It lexes the input and exits nonzero with `unsupported: parser`.

Public conformance runs consume only SQL-only fixtures and sanitized normalized
snapshots committed to this repository after license, privacy, and provenance
review. External tooling and source trees are not build or test dependencies.
