//! Typed errors for the whole crate.
//!
//! [`Error`] covers control-flow failures: a command cannot continue. [`ValidationError`]
//! covers per-document diagnostics, which are collected into a report rather than
//! short-circuiting, so `check` can list every problem at once.

use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use thiserror::Error as ThisError;

pub type Result<T> = std::result::Result<T, Error>;

/// A single-line metadata field subject to the same emptiness, length, and control
/// character rules regardless of which document format carries it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Field {
    Title,
    Summary,
    Domain,
    Slug,
}

impl std::fmt::Display for Field {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output.write_str(match self {
            Self::Title => "title",
            Self::Summary => "summary",
            Self::Domain => "domain",
            Self::Slug => "slug",
        })
    }
}

#[derive(Debug, ThisError)]
pub enum Error {
    #[error("usage: lore --plain PATH search|context|show|edit|list|check [ARG...]")]
    PlainUsage,
    #[error("edit requires a root Markdown filename or stem without a fragment")]
    PlainEditTarget,
    #[error("{} changed during editing; refusing to overwrite it", path.display())]
    EditConflict { path: PathBuf },
    #[error("refusing to save an empty Markdown file")]
    EmptyEdit,
    #[error("unknown Markdown anchor in `{target}`")]
    UnknownAnchor { target: String },
    // ---- filesystem ----
    /// `action` is the verb used in the message: "read" renders as
    /// "could not read <path>: <source>".
    #[error("could not {action} {}: {source}", path.display())]
    Io {
        action: &'static str,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not determine the current directory: {0}")]
    CurrentDirectory(#[source] io::Error),
    #[error("{} has no parent directory", path.display())]
    NoParentDirectory { path: PathBuf },
    #[error("{} has no file name", path.display())]
    NoFileName { path: PathBuf },
    #[error("path is not a directory: {}", path.display())]
    NotADirectory { path: PathBuf },
    #[error("path is not a regular file: {}", path.display())]
    NotARegularFile { path: PathBuf },
    #[error("{} already exists", path.display())]
    AlreadyExists { path: PathBuf },

    // ---- serialization ----
    #[error("{0}")]
    SerializeToml(#[from] toml::ser::Error),
    #[error("{0}")]
    SerializeYaml(#[from] serde_yaml_ng::Error),

    // ---- configuration ----
    #[error("docs path cannot be empty")]
    EmptyDocsPath,
    #[error("only `~` and `~/...` home paths are supported")]
    UnsupportedHomePath,
    #[error("{name} cannot be empty")]
    EmptyEnvironmentPath { name: &'static str },
    #[error("HOME is unavailable; set HOME or use LORE_PATH")]
    HomeUnavailable,
    #[error("docs path must be absolute: {}", path.display())]
    RelativeDocsPath { path: PathBuf },
    #[error("configured docs path must be absolute: {}", path.display())]
    RelativeConfiguredPath { path: PathBuf },
    #[error("invalid config {}: {source}", path.display())]
    InvalidConfig {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("config path is not a directory: {}", path.display())]
    ConfigPathNotDirectory { path: PathBuf },
    #[error("could not allocate a temporary config file in {}", path.display())]
    TemporaryConfigExhausted { path: PathBuf },

    // ---- wiki layout and locking ----
    #[error("wiki lock cannot be a symlink: {}", path.display())]
    LockSymlink { path: PathBuf },
    #[error("symlinks are not allowed inside the wiki: {}", path.display())]
    SymlinkInWiki { path: PathBuf },
    #[error("directory cannot be a symlink: {}", path.display())]
    DirectorySymlink { path: PathBuf },
    #[error("wiki directory cannot be a symlink: {}", path.display())]
    WikiDirectorySymlink { path: PathBuf },
    #[error("wiki path is not a directory: {}", path.display())]
    WikiPathNotDirectory { path: PathBuf },
    #[error("wiki is not initialized at {0}; run `lore init {0}`", path.display())]
    WikiNotInitialized { path: PathBuf },
    #[error("path escapes wiki root: {}", path.display())]
    PathEscapesRoot { path: PathBuf },

    // ---- wiki marker ----
    #[error("wiki marker is missing at {}; run `lore init`", path.display())]
    MarkerMissing { path: PathBuf },
    #[error("could not inspect wiki marker {}; repair its permissions: {source}", path.display())]
    MarkerInspect {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not read wiki marker {0}: {source}; move {0} aside, then run `lore init`", path.display())]
    MarkerRead {
        path: PathBuf,
        #[source]
        source: Box<Error>,
    },
    #[error("malformed wiki marker {0}: {source}; move {0} aside, then run `lore init`", path.display())]
    MarkerMalformed {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("unsupported wiki marker version {version} in {}; install a compatible lore version", path.display())]
    MarkerVersion { version: u32, path: PathBuf },

    // ---- size limits ----
    #[error("wiki size overflowed")]
    WikiSizeOverflow,
    #[error("wiki documents exceed the {limit_mib} MiB indexing limit")]
    WikiTooLarge { limit_mib: u64 },
    #[error("{} exceeds the {limit_mib} MiB document limit", path.display())]
    DocumentTooLarge { path: PathBuf, limit_mib: u64 },

    // ---- document parsing ----
    #[error("unsupported document: {}", path.display())]
    UnsupportedDocument { path: PathBuf },
    #[error("{} must begin with YAML frontmatter delimited by `---`", path.display())]
    MissingFrontmatter { path: PathBuf },
    #[error("{} has unterminated YAML frontmatter", path.display())]
    UnterminatedFrontmatter { path: PathBuf },
    #[error("invalid frontmatter {}: {source}", path.display())]
    InvalidFrontmatter {
        path: PathBuf,
        #[source]
        source: serde_yaml_ng::Error,
    },
    #[error("invalid metadata {}: {source}", path.display())]
    InvalidSidecar {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("kind must be `principle` or `recipe`")]
    InvalidKind,
    #[error("format must be `md`, `txt`, or `html`")]
    InvalidFormat,

    // ---- creating documents ----
    #[error("{field} cannot exceed {max} characters")]
    FieldTooLong { field: Field, max: usize },
    #[error("title cannot contain control characters")]
    TitleControlCharacters,
    #[error("{field} must contain a letter or number")]
    FieldHasNoWordCharacter { field: Field },
    #[error("a document with slug `{slug}` already exists")]
    SlugExists { slug: String },

    // ---- lookup and removal ----
    #[error("no document has slug `{slug}`")]
    UnknownSlug { slug: String },
    #[error("duplicate slug `{slug}`; run `lore check`")]
    AmbiguousSlug { slug: String },
    #[error("cannot remove `{slug}`; linked from {}", sources.join(", "))]
    LinkedFrom { slug: String, sources: Vec<String> },

    // ---- transactions and crash recovery ----
    #[error("invalid transaction marker {}: {source}", path.display())]
    TransactionMarker {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("unsupported transaction marker version {version} in {}", path.display())]
    TransactionVersion { version: u32, path: PathBuf },
    #[error("invalid transaction id in {}", path.display())]
    TransactionId { path: PathBuf },
    #[error("invalid primary path in {}", path.display())]
    TransactionPrimary { path: PathBuf },
    #[error("transaction slug mismatch in {}", path.display())]
    TransactionSlugMismatch { path: PathBuf },
    #[error("transaction sidecar mismatch in {}", path.display())]
    TransactionSidecarMismatch { path: PathBuf },
    #[error("commit marker slug mismatch in {}", path.display())]
    CommitMarkerMismatch { path: PathBuf },
    #[error("pending marker slug mismatch in {}", path.display())]
    PendingMarkerMismatch { path: PathBuf },
    #[error("recovery found both {} and {}", source_path.display(), destination.display())]
    RecoveryConflict {
        source_path: PathBuf,
        destination: PathBuf,
    },

    // ---- staging, quarantine, and durable publication ----
    #[error("could not stage {}: {source}; document recovery is in {}: {rollback}", path.display(), staging.display())]
    StageFailedAfterRollback {
        path: PathBuf,
        #[source]
        source: io::Error,
        staging: PathBuf,
        rollback: io::Error,
    },
    #[error("could not quarantine {}: {source}; document recovery is in {}: {rollback}", path.display(), staging.display())]
    QuarantineFailedAfterRollback {
        path: PathBuf,
        #[source]
        source: io::Error,
        staging: PathBuf,
        rollback: io::Error,
    },
    #[error("no draft artifacts remain to preserve")]
    NoDraftArtifacts,
    #[error("document was removed from the wiki but cleanup failed; recoverable files remain in {}: {source}", staging.display())]
    CleanupFailed {
        staging: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not allocate a temporary file for {}", path.display())]
    TemporaryFileExhausted { path: PathBuf },
    #[error("could not allocate a deletion staging directory in {}", path.display())]
    StagingExhausted { path: PathBuf },
    #[error("could not durably publish documents in {}: {source}; publication was rolled back", path.display())]
    PublishRolledBack {
        path: PathBuf,
        #[source]
        source: Box<Error>,
    },
    #[error("could not durably publish documents in {}: {source}; rollback was incomplete: {}", path.display(), failures.join("; "))]
    PublishRollbackIncomplete {
        path: PathBuf,
        #[source]
        source: Box<Error>,
        failures: Vec<String>,
    },

    // ---- command line ----
    #[error("unknown option `{option}`")]
    UnknownOption { option: String },
    #[error("unknown add option `{option}`")]
    UnknownAddOption { option: String },
    #[error("unknown drafts command `{command}`; use `lore drafts` or `lore drafts prune`")]
    UnknownDraftsCommand { command: String },
    #[error("init accepts at most one path")]
    InitTooManyPaths,
    #[error("init requires a path when stdin is not a terminal")]
    InitRequiresPath,
    #[error("{command} requires a slug")]
    MissingSlug { command: &'static str },
    #[error("{option} requires a value")]
    MissingOptionValue { option: String },
    #[error("add requires --kind principle|recipe")]
    AddRequiresKind,
    #[error("add requires --domain DOMAIN")]
    AddRequiresDomain,
    #[error("add requires a title")]
    AddRequiresTitle,
    #[error("no documents match `{query}`")]
    NoMatches { query: String },

    // ---- editor lifecycle ----
    #[error("invalid VISUAL or EDITOR value: {0}")]
    InvalidEditor(#[source] shell_words::ParseError),
    #[error("VISUAL or EDITOR is empty")]
    EmptyEditor,
    #[error("could not run editor `{editor}`: {source}")]
    EditorSpawn {
        editor: String,
        #[source]
        source: io::Error,
    },
    #[error("editor exited with status {status}")]
    EditorFailed { status: ExitStatus },
    #[error("could not write validation prompt: {0}")]
    ValidationPromptWrite(#[source] io::Error),
    #[error("could not read validation response: {0}")]
    ValidationPromptRead(#[source] io::Error),
    #[error("editor removed or moved {}", path.display())]
    EditorMovedDocument { path: PathBuf },
    #[error("document is invalid")]
    DocumentInvalid,
    #[error("{source}; draft preserved in {}", path.display())]
    DraftPreserved {
        #[source]
        source: Box<Error>,
        path: PathBuf,
    },
    #[error("{source}; could not quarantine the draft: {cause}")]
    DraftQuarantineFailed {
        #[source]
        source: Box<Error>,
        cause: Box<Error>,
    },

    // ---- aggregated document validation ----
    #[error("{}", .0.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n"))]
    Invalid(Vec<ValidationError>),

    // ---- terminal ----
    #[error("{0}")]
    Terminal(#[source] io::Error),
}

impl Error {
    /// Builds an [`Error::Io`] for `action`, e.g. `Error::io("read", path)`.
    pub fn io(action: &'static str, path: impl Into<PathBuf>) -> impl FnOnce(io::Error) -> Self {
        let path = path.into();
        move |source| Self::Io {
            action,
            path,
            source,
        }
    }
}

/// A problem with one document, reported rather than propagated so that a single bad
/// file cannot hide the rest of the wiki.
#[derive(Debug, ThisError)]
pub enum ValidationError {
    /// The wiki could not be read at all, so no per-document diagnosis is possible.
    #[error("{0}")]
    Wiki(#[from] Error),
    #[error("{source}")]
    Unreadable {
        path: PathBuf,
        #[source]
        source: Error,
    },
    #[error("{} has an empty `{field}`", path.display())]
    EmptyField { path: PathBuf, field: Field },
    #[error("{} has `{field}` longer than {max} characters", path.display())]
    FieldTooLong {
        path: PathBuf,
        field: Field,
        max: usize,
    },
    #[error("{} has control characters in `{field}`", path.display())]
    ControlCharacters { path: PathBuf, field: Field },
    #[error("{} has more than {max} tags", path.display())]
    TooManyTags { path: PathBuf, max: usize },
    #[error("{} has an empty tag", path.display())]
    EmptyTag { path: PathBuf },
    #[error("{} has a tag longer than {max} characters", path.display())]
    TagTooLong { path: PathBuf, max: usize },
    #[error("{} has control characters in a tag", path.display())]
    TagControlCharacters { path: PathBuf },
    #[error("{} has invalid slug `{slug}`; use lowercase words separated by hyphens", path.display())]
    InvalidSlug { path: PathBuf, slug: String },
    #[error("{} has invalid domain `{domain}`; use lowercase words separated by hyphens", path.display())]
    InvalidDomain { path: PathBuf, domain: String },
    #[error("{} does not match its metadata; expected {}", path.display(), expected.display())]
    PathMismatch { path: PathBuf, expected: PathBuf },
    #[error("duplicate slug `{slug}` in {} and {}", previous.display(), path.display())]
    DuplicateSlug {
        slug: String,
        path: PathBuf,
        previous: PathBuf,
    },
    #[error("{} links to unknown slug `[[{slug}]]`", path.display())]
    UnknownLink { path: PathBuf, slug: String },
    #[error("{} has an unresolved Markdown link `{target}`", path.display())]
    MarkdownLink { path: PathBuf, target: String },
}

impl ValidationError {
    /// The document this diagnostic is about, or `None` for a wiki-wide failure.
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Wiki(_) => None,
            Self::Unreadable { path, .. }
            | Self::EmptyField { path, .. }
            | Self::FieldTooLong { path, .. }
            | Self::ControlCharacters { path, .. }
            | Self::TooManyTags { path, .. }
            | Self::EmptyTag { path }
            | Self::TagTooLong { path, .. }
            | Self::TagControlCharacters { path }
            | Self::InvalidSlug { path, .. }
            | Self::InvalidDomain { path, .. }
            | Self::PathMismatch { path, .. }
            | Self::DuplicateSlug { path, .. }
            | Self::UnknownLink { path, .. }
            | Self::MarkdownLink { path, .. } => Some(path),
        }
    }

    /// Whether `target` has to be changed to clear this diagnostic. A duplicate slug
    /// implicates both documents, and a wiki-wide failure implicates every document.
    pub fn concerns(&self, target: &Path) -> bool {
        match self {
            Self::Wiki(_) => true,
            Self::DuplicateSlug { path, previous, .. } => path == target || previous == target,
            other => other.path() == Some(target),
        }
    }
}
