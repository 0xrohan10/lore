# Repository Guidelines

## Structure

- `src/main.rs`: CLI dispatch, editor lifecycle, and human/agent output modes.
- `src/error.rs`: `Error` for control-flow failures and `ValidationError` for per-document diagnostics.
- `src/config.rs`: persistent docs-location resolution and atomic config writes.
- `src/model.rs`: document formats, metadata, filesystem layout, validation, and wiki links.
- `src/search.rs`: local hybrid lexical ranking and bounded excerpt generation.
- `src/ui.rs`: interactive terminal search picker.
- `tests/cli.rs`: end-to-end tests that drive the built binary in a temporary wiki.
- `skills/lore/`: installable model-invoked skill for retrieving wiki guidance.
- `Cargo.toml` and `Cargo.lock`: Rust package and locked dependencies.

## Commands

- `cargo build`: Build a debug binary.
- `cargo test`: Run unit and CLI tests.
- `cargo audit`: Check dependencies against the RustSec advisory database.
- `cargo fmt --check`: Check formatting.
- `cargo clippy --all-targets --all-features -- -D warnings`: Run lints.
- `make`: Run formatting, linting, and tests.

## Conventions

- Never run tests against the real config or docs directory; use model-level temporary directories or set both `LORE_CONFIG` and `LORE_PATH`. CLI tests must also clear `VISUAL` and set `EDITOR`, or a failing test will block on a real editor.
- Prefer the standard library over a third-party crate when it covers the need; file locking uses `std::fs::File`, which sets the 1.89 MSRV in `Cargo.toml`.
- Keep document paths derived from validated `kind`, `domain`, and globally unique `slug` metadata.
- Require the wiki marker on normal commands; only `init` may create a wiki root.
- Hold a shared lock for reads and an exclusive lock across validation plus mutation. Do not hold a lock while the interactive picker is open; take the exclusive lock only once a document is selected.
- Keep retrieval (`search`, `context`, `show`, `list`) tolerant of individual bad documents and keep `check` strict.
- Scope `edit` and `show` to the document asked for: resolve through `find_editable` or `find_parsed` so an invalid document can still be reached, and require only diagnostics that `ValidationError::concerns` attributes to it before finishing. A broken file elsewhere must warn, not block.
- Report usage errors before opening the wiki, so a mistyped flag never surfaces as a missing wiki.
- Treat Markdown frontmatter and text/HTML sidecars as one logical metadata schema.
- Rebuild search state from disk; do not add a persistent index without a concrete performance need. Precomputing a lowercased corpus was measured and is slower than lowercasing per document, which stays cache-hot; the real cost is the per-term scan.
- Keep `context` output bounded and stable for LLM callers.
- Weight query terms by rarity and match at word starts; validate ranking changes against a query set with expected answers rather than the one query that prompted them.
- Return typed errors, never `String`. Add a variant to `Error` or `ValidationError` rather than formatting a message at the call site, and reuse `Error::io("verb", path)` for filesystem failures.
- Assert on error variants with `matches!` in tests, not on substrings of their rendered text.
- Add focused Rust tests for storage, validation, links, ranking, and lifecycle changes, and a `tests/cli.rs` case for anything that changes argument handling, exit codes, or stderr.
