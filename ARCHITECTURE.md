# Architecture

This workspace implements a source-preserving T-SQL lexer, a handwritten parser,
a canonical SQL generator, and the tools used to validate them. It is not a SQL
execution engine, catalog binder, or complete implementation of every T-SQL
production. Supported syntax is explicit and dialect-dependent; see the
[syntax inventory](inventory/README.md) and [support matrix](PLAN.md#3-measured-support-matrix).

The project is unreleased. Correct T-SQL semantics, demonstrated by functional
tests, and a small, clear public API take priority over retaining an incorrect
or unnecessarily complicated compatibility surface.

## The eight crates

All paths below are under `crates/`. Dependency lists describe normal workspace
dependencies, not development-only test dependencies.

| Directory / Cargo package | Responsibility | Workspace dependencies |
| --- | --- | --- |
| `tsql-model` / `tsql-model` | Shared values: source identities, UTF-8 byte spans, tokens and trivia, diagnostics, dialects, and the batch-first AST. Contains no lexer or parser implementation. | None |
| `tsql-api` / `tsql-api` | `Lexer`, `Parser`, and `Generator` contracts; stage outputs and `EngineError`; `AstVisitor` and AST walking. Separates processing interfaces from concrete implementations. | `tsql-model` |
| `tsql-lexer` / `tsql-lexer` | `TsqlLexer`: converts source text to tokens while retaining exact spelling, comments, whitespace, and spans. | `tsql-api`, `tsql-model` |
| `tsql-engine` / `tsql-engine` | `Engine` composes injected lexer/parser stages. `HandwrittenParser` implements statement grammar and Pratt expression parsing; `HandwrittenGenerator` validates AST shapes and emits canonical SQL. | `tsql-api`, `tsql-model` |
| `tsql-facade` / `tsql-parser` | Application entry point, `TsqlParser`, plus re-exports. Wires the concrete lexer, parser, and generator by default; permits explicit stage replacement. The directory name differs from the Cargo package name. | `tsql-api`, `tsql-engine`, `tsql-lexer`, `tsql-model` |
| `tsql-differential` / `tsql-differential` | Reviewed corpus and inventory loading, normalized observations and AST fingerprints, content hashes, frozen snapshots, comparison and round-trip contracts. It defines test boundaries without choosing a concrete parser implementation. | `tsql-api`, `tsql-model` |
| `tsql-fuzz` / `tsql-fuzz` | Deterministic mutation, recovery and round-trip checks, minimized regressions, and performance/resource-reporting support. Exercises the public pipeline rather than a second parser. | `tsql-differential`, `tsql-parser` |
| `tsql-parser-cli` / `tsql-parser-cli` | Command-line parse/generate operations, reviewed-corpus verification, inventory validation, and inventory reports. Adapts the facade and evidence contracts to executable commands. | `tsql-differential`, `tsql-parser` |

Dependencies point toward the shared model and contracts. In particular,
`tsql-engine` does not normally depend on `tsql-lexer`: its `Engine` accepts a
`Lexer` implementation, and the facade chooses `TsqlLexer`. Engine tests also use
`tsql-lexer` and `tsql-differential`; those development dependencies do not put
conformance tooling into the application's normal parser dependency graph.

## Processing a script

1. The caller supplies a `Source` and an explicit `Dialect`, normally through
   `TsqlParser::default().parse(...)`.
2. The facade delegates to `Engine`. The configured lexer produces `LexOutput`
   with tokens, retained trivia, and lexical diagnostics.
3. The engine passes that output, the same source, and the dialect to the parser.
   The handwritten parser validates its input, frames batches and statements,
   parses expressions, and returns a `ParseOutput` containing a `Script` and
   ordered diagnostics.
4. A caller can inspect the tree or traverse it through `AstVisitor` and
   `walk_script`. Generation is a separate operation: the facade invokes its
   configured `Generator` on the script and dialect.

The generator produces deterministic canonical SQL, not the original formatting.
Exact source reconstruction belongs to the source/token/trivia contracts. A
parse/generate/reparse round trip checks semantic stability and formatting
idempotence; it does not by itself establish that the syntax is valid T-SQL.

## Error and fidelity boundaries

- Source spans are half-open UTF-8 byte ranges, not character or UTF-16 indices.
  Tokens preserve their original text and leading trivia.
- `GO` is represented at the batch boundary, with an optional repeat count;
  it is not an ordinary SQL statement to execute.
- A returned `ParseOutput` can contain recovery diagnostics. A recovery AST is
  not proof that the input is valid; callers must inspect diagnostics.
- Stage failures and explicitly unsupported syntax use `EngineError`. The
  composition engine propagates stage errors rather than replacing them with
  an empty successful result. Unsupported sentinel implementations follow the
  same rule.
- Public ASTs can be constructed without parsing. Generation must reject
  invalid or unsupported shapes rather than assume that every input tree came
  from the parser.
- Grammar and dialect restrictions belong in concrete stages. A token-shaped
  command or successful round trip must not be advertised as complete grammar
  support. Correctness requires positive, negative, and dialect-specific tests.

## Evidence and testing

`conformance/` stores reviewed SQL fixtures, manifests, and normalized snapshots.
`tsql-differential` validates their identities, hashes, profiles, and provenance
before comparing observations. Its `Subject`, `RoundTripSubject`, and
`FixtureImporter` boundaries operate on public values and reviewed files; the
harness does not require an external SQL service or another parser at runtime.

`inventory/` records syntax-family claims separately from AST variants. The CLI
runs inventory examples through the actual pipeline, so stale evidence or an
incorrect acceptance claim is a failure, not a reason to weaken the parser.
`fuzz/` stores deterministic regression and performance inputs used by
`tsql-fuzz` and the scripts in `scripts/`.

When adding grammar, keep model changes, parsing, generation, visitor traversal,
normalized fingerprints, and applicable inventory evidence consistent. Add
functional cases that demonstrate the intended semantics and reject malformed
forms; do not rely only on AST round trips or token recognition. Prefer extending
existing contracts to introducing a parallel processing path.

Use the existing [validation commands](README.md#validate) for formatting,
Clippy, workspace tests, doctests, and documentation. Focused integration tests
live beside the relevant crate; corpus, inventory, and fuzz checks cover
cross-crate behavior. A passing test run is evidence for its exact revision and
scope, not an automatic release or publishing guarantee.
