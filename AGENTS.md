# Repository Guidelines

## Structure

- `src/main.rs`: CLI dispatch, editor lifecycle, and human/agent output modes.
- `src/error.rs`: `Error` for control-flow failures and `ValidationError` for per-document diagnostics.
- `src/config.rs`: persistent docs-location resolution and atomic config writes.
- `src/model.rs`: document formats, metadata, filesystem layout, validation, and wiki links.
- `src/search.rs`: local hybrid lexical ranking and bounded excerpt generation.
- `src/ui.rs`: interactive terminal search picker.
- `skills/lore/`: installable model-invoked skill for retrieving wiki guidance.
- `Cargo.toml` and `Cargo.lock`: Rust package and locked dependencies.

## Commands

- `cargo build`: Build a debug binary.
- `cargo test`: Run Rust unit tests.
- `cargo fmt --check`: Check formatting.
- `cargo clippy --all-targets --all-features -- -D warnings`: Run lints.
- `make`: Run formatting, linting, and tests.

## Conventions

- Never run tests against the real config or docs directory; use model-level temporary directories or set both `LORE_CONFIG` and `LORE_PATH`.
- Keep document paths derived from validated `kind`, `domain`, and globally unique `slug` metadata.
- Require the wiki marker on normal commands; only `init` may create a wiki root.
- Hold a shared lock for reads and an exclusive lock across validation plus mutation. Do not hold a lock while the interactive picker is open; take the exclusive lock only once a document is selected.
- Keep retrieval (`search`, `context`, `show`, `list`) tolerant of individual bad documents and keep `check` plus every mutating command strict.
- Treat Markdown frontmatter and text/HTML sidecars as one logical metadata schema.
- Rebuild search state from disk; do not add a persistent index without a concrete performance need.
- Keep `context` output bounded and stable for LLM callers.
- Return typed errors, never `String`. Add a variant to `Error` or `ValidationError` rather than formatting a message at the call site, and reuse `Error::io("verb", path)` for filesystem failures.
- Assert on error variants with `matches!` in tests, not on substrings of their rendered text.
- Add focused Rust tests for storage, validation, links, ranking, and lifecycle changes.
