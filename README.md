# lore

`lore` is a local personal wiki for reusable engineering knowledge. It keeps architecture principles, code-style decisions, and implementation recipes in a directory you choose, then makes the relevant guidance easy for you or a coding agent to retrieve.

Search is entirely local. `lore` rebuilds its in-memory index from the files on every query, ranks matches across metadata and content, and returns bounded excerpts instead of flooding an agent's context window.

## Install

Build from a Git clone:

```sh
git clone https://github.com/0xrohan10/lore.git
cd lore
cargo build --release
mkdir -p ~/.local/bin
install -m 755 target/release/lore ~/.local/bin/lore
```

Make sure `~/.local/bin` is on your `PATH`. `lore` uses `$VISUAL`, then `$EDITOR`, and falls back to `vi` when it needs to open a document.

## Read and edit an existing Markdown wiki

Use `--plain PATH` for each command. It ignores `LORE_PATH`, `LORE_CONFIG`, and saved settings. Only `edit` can write a document. No initialization, index file, or lock file is needed.

For CargoGrid on the Studio, run these commands in a shell:

```sh
cd ~/Developer/projects/lore
cargo build --locked --offline
cg() { "$HOME/Developer/projects/lore/target/debug/lore" --plain "$HOME/Docs/projects/cargogrid" "$@"; }
cg check
cg list
cg search "shipment"
cg context "shipment"
```

`cg` lasts for this shell session. Use `cg show 'FILE.md'` with a filename from `cg list`, or copy a citation destination into `cg show 'FILE.md#anchor'`. Whole-file output preserves the original Markdown. Fragment output starts at the anchor and stops at the next anchor or section boundary.

Lore indexes visible root-level `.md` files in memory on each command. It uses the first `# ` heading as the title and the case-sensitive filename stem as the slug. No frontmatter is required. `search` and `context` print up to five excerpts. `check` verifies inline links such as `[source](./FILE.md#anchor)` and `[local](#anchor)` against this index. It recognizes standalone HTML anchors (`<a id="anchor"></a>` or `name`) and simple hyphenated heading slugs. It does not follow external links or scan subdirectories.

### Edit a page

Run `cg edit` in a terminal. Type to filter the pages, use the arrow keys to select one, and press Enter to edit or Esc to cancel. To skip the picker, use `cg edit 'FILE.md'` with the exact name from `cg list`. A filename stem also works. Omit `#anchor` when editing.

Lore opens a private temporary copy in `$VISUAL`, `$EDITOR`, or `vi`, in that order. Use a command that waits for the editor to close. Save and exit to publish, or exit without saving to cancel. Keep the existing citation IDs when you revise the text.

Lore reloads the wiki before saving. It rejects empty pages, invalid UTF-8, unreadable pages, changes to the original, and new broken links, including references from other pages. It checks the inline link forms described above, not all Markdown syntax. Other existing broken links do not block a save. If an edit fails and a changed draft remains, Lore prints its temporary path. Copy your changes from that file into a fresh edit before the system clears temporary files.

Lore locks the directory during validation and replaces one file atomically. Other programs can ignore the lock. Avoid editing the same file in another program during the save. Lore does not create, rename, or delete pages in plain mode.

## Initialize a managed wiki

Choose the directory that should contain your wiki:

```sh
lore init ~/Docs
```

Running `lore init` without a path opens an interactive prompt. The command creates the `principles/` and `recipes/` structure and saves the selected location to `$XDG_CONFIG_HOME/lore/config.toml`, or `~/.config/lore/config.toml` when `XDG_CONFIG_HOME` is unset.

Initialization is required once before using the wiki. The prompt defaults to `~/Docs` when no location has been saved. Running `lore init` again changes the saved location without moving documents from the previous location.

Initialization validates an existing directory before saving it. A directory containing unsupported lore documents is rejected rather than persisted as a broken wiki.

## Knowledge Model

The selected wiki directory is initialized with this structure:

```text
<docs-root>/
├── principles/
│   ├── architecture/
│   │   └── deep-modules.md
│   └── rust/
│       └── typed-errors.md
└── recipes/
    ├── testing/
    │   └── integration-test-boundaries.md
    └── deployment/
        └── release-checklist.txt
```

A **principle** explains a durable rule or design position. A **recipe** explains how to perform a repeatable task. Every document also belongs to an explicit domain such as `architecture`, `rust`, `testing`, or `deployment`.

Slugs are globally unique across the wiki. Titles and domains are normalized to lowercase, hyphenated paths when a document is created.

## Add Knowledge

Create a Markdown principle:

```sh
lore add --kind principle --domain architecture "Deep Modules"
```

Create a recipe in another supported format:

```sh
lore add --kind recipe --domain deployment --format txt "Release Checklist"
lore add --kind recipe --domain frontend --format html "Accessible Dialog"
```

`--format` accepts `md`, `txt`, or `html` and defaults to Markdown. The new document opens in your editor. `lore` validates it after the editor exits; invalid documents are reopened until corrected or discarded.

### Markdown Metadata

Markdown stores metadata in YAML frontmatter:

```markdown
---
title: Deep Modules
summary: Prefer small interfaces that hide substantial implementation detail.
tags:
  - architecture
  - module-design
kind: principle
domain: architecture
slug: deep-modules
---

# Deep Modules
```

`title`, `summary`, `tags`, `kind`, `domain`, and `slug` are required fields. A summary must be filled in before a new document is accepted.

### Text And HTML Metadata

Text and HTML documents keep the same metadata in an adjacent hidden TOML sidecar:

```text
release-checklist.txt
.release-checklist.lore.toml
```

Both the document and its sidecar open in the editor. Sidecars are implementation metadata and are not indexed as standalone documents.

## Wiki Links

Link documents with a globally unique slug:

```text
See [[deep-modules]] for the underlying design principle.
See [[deep-modules|the module design guidance]] for a labeled link.
```

`lore check` rejects broken links and duplicate slugs. Removing a document is also refused while another document links to it.

## Search

Open the interactive fuzzy finder:

```sh
lore
lore error handling
lore search error handling
```

When stdin and stdout are terminals, search opens an interactive picker and the selected document opens in your editor. Search ranks title and slug matches first, followed by tags, summary, and full document text. HTML is searched as visible text rather than raw markup.

Query terms match at the start of a word, so `error` finds `errors` without `a` matching every `partial`. Terms shorter than three characters must match a whole word. This keeps a natural-language query such as `should I add a dependency` from being swamped by its filler words.

When output is piped, search prints the five highest-ranked excerpts instead:

```sh
lore search module boundaries | less
```

## LLM Retrieval

Use `context` when a coding agent needs relevant guidance. It always emits ranked, bounded excerpts, even when called from a terminal:

```sh
lore context "error handling in rust"
```

Each result includes its title, globally unique slug, kind, domain, tags, relative path, score, and a short excerpt. Metadata lengths, result count, and excerpt size are capped so `context` output remains bounded. An agent can request the complete document after identifying the right result:

```sh
lore show typed-errors
```

A practical instruction for project-level agent guidance is:

```text
Before making architectural or code-style decisions, run `lore context "<relevant topic>"`.
Use `lore show <slug>` when a result needs to be read in full.
```

### Agent Skill

This repository includes a model-invoked skill that teaches compatible coding agents when and how to retrieve guidance without overloading their context windows. Install it globally with the [`skills`](https://skills.sh/) CLI:

```sh
npx skills add 0xrohan10/lore --skill lore --global
```

The installer will ask which compatible agents should receive the skill. Restart those agents after installation. Pull future skill updates with:

```sh
npx skills update lore --global
```

## Commands

```text
lore [QUERY]             Search interactively on a TTY; print excerpts otherwise
lore init [PATH]         Choose and initialize the persistent docs location
lore search [QUERY]      Explicit search command with the same adaptive behavior
lore context [QUERY]     Always print ranked excerpts for an agent
lore add [OPTIONS] TITLE Create and validate an editor template
lore show SLUG           Print one complete document with metadata
lore edit SLUG           Edit a document and validate the wiki afterward
lore remove SLUG         Permanently remove an unreferenced document
lore list                List slugs, kinds, domains, and paths
lore drafts [prune]      List drafts left by an interrupted edit, or remove them
lore check               Validate every document and wiki link
lore --help              Show command help
lore --version           Show the version
```

Add options:

```text
-k, --kind principle|recipe
-d, --domain DOMAIN
-f, --format md|txt|html
```

## Validation

`lore check` verifies:

- Every supported document can be parsed.
- Required metadata is present.
- Single-line metadata contains no terminal control characters and stays within size limits.
- Slugs and domains use normalized lowercase names.
- File paths agree with document metadata.
- Slugs are globally unique.
- Every `[[wiki-link]]` resolves.

`check`, `add`, `edit`, and `remove` require the whole wiki to be valid. Retrieval commands do not: `search`, `context`, `show`, and `list` skip any document that fails to parse or validate, name it in a `warning:` line on stderr, and serve the rest. One malformed file therefore cannot hide the wiki from an agent. Run `lore check` to see every problem at once.

`lore context` treats "no relevant guidance" as a normal answer and exits `0`; `lore search` exits non-zero on no match, like `grep`.

Individual documents are limited to 2 MiB, and the in-memory search corpus is limited to 64 MiB. These bounds prevent one file from exhausting the process while rebuilding the index.

The utility does not initialize or operate Git. If the configured docs directory is already a repository, normal Git history provides recovery for edits and removals.

If a newly created document cannot be validated non-interactively or its editor fails, `lore` moves the draft into the hidden `<docs-root>/.lore-drafts/` directory and reports its recovery path. Explicitly choosing to discard a draft removes it permanently.

Run `lore drafts` to see what has accumulated there and `lore drafts prune` to remove all of it.

## Environment

| Variable | Purpose |
| --- | --- |
| `LORE_PATH` | Temporarily override the saved docs location |
| `LORE_CONFIG` | Override the config file path |
| `VISUAL` | Preferred editor command |
| `EDITOR` | Fallback editor command |

Path resolution uses `LORE_PATH` first, then the location saved by `lore init`, then `~/Docs`. Overrides must be non-empty and must point to an initialized wiki. `LORE_PATH` and `LORE_CONFIG` are useful for testing or maintaining separate configurations:

```sh
LORE_CONFIG=/tmp/lore-config.toml lore init /tmp/example-lore
LORE_PATH=/tmp/example-lore lore check
```

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
cargo audit
cargo build --release
```

`lore` requires Rust 1.89 or newer, which is where `std` gained the file-locking
API used to guard the wiki. `cargo test` runs both the unit tests and the
end-to-end tests in `tests/cli.rs`, which drive the built binary against
temporary wikis.

Run formatting, linting, and tests together with:

```sh
make
```

## License

MIT. See `LICENSE`.
