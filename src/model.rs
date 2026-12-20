use crate::error::{Error, Field, Result, ValidationError};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

pub mod plain;

const MAX_TITLE_CHARS: usize = 200;
const MAX_SUMMARY_CHARS: usize = 500;
const MAX_TAGS: usize = 32;
const MAX_TAG_CHARS: usize = 64;
const MAX_IDENTIFIER_CHARS: usize = 80;
const MAX_DOCUMENT_BYTES: u64 = 2 * 1024 * 1024;
const MAX_WIKI_BYTES: u64 = 64 * 1024 * 1024;
const MARKER_NAME: &str = ".lore.toml";
const DRAFTS_NAME: &str = ".lore-drafts";
const LOCK_NAME: &str = ".lore.lock";
const PENDING_SUFFIX: &str = ".lore-pending";
const COMMITTED_SUFFIX: &str = ".lore-committed";
const MARKER_VERSION: u32 = 1;
const TRANSACTION_VERSION: u32 = 1;
static NEXT_STAGING_DIRECTORY: AtomicU64 = AtomicU64::new(0);
static NEXT_TEMPORARY_FILE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[serde(skip)]
    Plain,
    Principle,
    Recipe,
}

impl FromStr for Kind {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "principle" | "principles" => Ok(Self::Principle),
            "recipe" | "recipes" => Ok(Self::Recipe),
            _ => Err(Error::InvalidKind),
        }
    }
}

impl Kind {
    pub fn directory(self) -> &'static str {
        match self {
            Self::Plain => "",
            Self::Principle => "principles",
            Self::Recipe => "recipes",
        }
    }
}

impl std::fmt::Display for Kind {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Plain => write!(output, "plain"),
            Self::Principle => write!(output, "principle"),
            Self::Recipe => write!(output, "recipe"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    Markdown,
    Text,
    Html,
}

impl FromStr for Format {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "md" | "markdown" => Ok(Self::Markdown),
            "txt" | "text" => Ok(Self::Text),
            "html" | "htm" => Ok(Self::Html),
            _ => Err(Error::InvalidFormat),
        }
    }
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Markdown => "md",
            Self::Text => "txt",
            Self::Html => "html",
        }
    }

    fn from_path(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "md" | "markdown" => Some(Self::Markdown),
            "txt" => Some(Self::Text),
            "html" | "htm" => Some(Self::Html),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Metadata {
    pub title: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub kind: Kind,
    pub domain: String,
    pub slug: String,
}

#[derive(Clone, Debug)]
pub struct Document {
    pub metadata: Metadata,
    pub path: PathBuf,
    pub content: String,
    pub format: Format,
}

impl Document {
    pub fn sidecar_path(&self) -> Option<PathBuf> {
        (self.format != Format::Markdown).then(|| sidecar_path(&self.path))
    }

    pub fn links(&self) -> Vec<String> {
        wiki_links(&self.content)
    }

    pub fn pending_path(&self) -> PathBuf {
        pending_path(&self.path)
    }

    pub fn committed_path(&self) -> PathBuf {
        committed_path(&self.path)
    }

    pub fn agent_view(&self, root: &Path) -> String {
        let relative = self.path.strip_prefix(root).unwrap_or(&self.path);
        let metadata = AgentMetadata {
            title: &self.metadata.title,
            summary: &self.metadata.summary,
            tags: &self.metadata.tags,
            kind: self.metadata.kind,
            domain: &self.metadata.domain,
            slug: &self.metadata.slug,
            path: relative.to_string_lossy().into_owned(),
        };
        let frontmatter =
            serde_yaml_ng::to_string(&metadata).expect("serializing document metadata cannot fail");
        format!("---\n{frontmatter}---\n{}", self.content)
    }
}

#[derive(Serialize)]
struct AgentMetadata<'a> {
    title: &'a str,
    summary: &'a str,
    tags: &'a [String],
    kind: Kind,
    domain: &'a str,
    slug: &'a str,
    path: String,
}

pub struct Wiki {
    root: PathBuf,
}

/// A directory of files preserved after an edit was interrupted or abandoned.
pub struct Draft {
    pub path: PathBuf,
    pub files: Vec<String>,
}

pub struct WikiLock {
    file: File,
}

impl Drop for WikiLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

#[derive(Deserialize, Serialize)]
struct Marker {
    version: u32,
}

#[derive(Clone, Deserialize, Serialize)]
struct TransactionRecord {
    version: u32,
    id: String,
    primary: String,
    sidecar: Option<String>,
}

impl Wiki {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn initialize(&self) -> Result<()> {
        ensure_directory(&self.root)?;
        let _lock = self.lock(true)?;
        ensure_directory(&self.root.join("principles"))?;
        ensure_directory(&self.root.join("recipes"))?;

        let marker = self.root.join(MARKER_NAME);
        if marker.exists() {
            validate_marker(&marker)?;
            recover_interrupted_writes(&self.root, &self.root, true)?;
        } else {
            recover_interrupted_writes(&self.root, &self.root, false)?;
        }

        self.validate().map_err(Error::Invalid)?;

        if marker.exists() {
            return Ok(());
        }

        let content = toml::to_string_pretty(&Marker {
            version: MARKER_VERSION,
        })?;
        write_artifacts(&[(&marker, content.as_bytes())])
    }

    pub fn open(&self) -> Result<()> {
        ensure_existing_directory(&self.root)?;
        ensure_existing_directory(&self.root.join("principles"))?;
        ensure_existing_directory(&self.root.join("recipes"))?;
        validate_marker(&self.root.join(MARKER_NAME))?;

        let _lock = self.lock(true)?;
        recover_interrupted_writes(&self.root, &self.root, true)
    }

    pub fn lock_shared(&self) -> Result<WikiLock> {
        self.lock(false)
    }

    pub fn lock_exclusive(&self) -> Result<WikiLock> {
        self.lock(true)
    }

    fn lock(&self, exclusive: bool) -> Result<WikiLock> {
        let path = self.root.join(LOCK_NAME);
        if fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            return Err(Error::LockSymlink { path });
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(Error::io("open wiki lock", &path))?;

        let attempt = if exclusive {
            file.try_lock()
        } else {
            file.try_lock_shared()
        };
        match attempt {
            Ok(()) => return Ok(WikiLock { file }),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(err)) => return Err(Error::io("lock wiki", &self.root)(err)),
        }

        crate::print_stderr_line(&format!(
            "waiting for another lore process to finish with {}",
            self.root.display()
        ));

        if exclusive {
            file.lock()
        } else {
            file.lock_shared()
        }
        .map_err(Error::io("lock wiki", &self.root))?;

        Ok(WikiLock { file })
    }

    /// Reads every document, keeping the ones that parsed and collecting a message for
    /// each one that did not. Whole-wiki failures stay fatal; a single bad file does not.
    fn load(&self) -> Result<(Vec<Document>, Vec<ValidationError>)> {
        let mut paths = Vec::new();
        collect_documents(&self.root, &mut paths)?;
        Self::load_paths(paths, |path| self.read_document(path))
    }

    fn load_paths(
        paths: Vec<PathBuf>,
        read: impl Fn(PathBuf) -> Result<Document>,
    ) -> Result<(Vec<Document>, Vec<ValidationError>)> {
        let total_bytes = paths.iter().try_fold(0_u64, |total, path| {
            let primary_bytes = fs::symlink_metadata(path)
                .map_err(Error::io("inspect", path))?
                .len();
            let sidecar_bytes = match Format::from_path(path) {
                Some(Format::Text | Format::Html) => {
                    let sidecar = sidecar_path(path);
                    fs::symlink_metadata(&sidecar)
                        .map_err(Error::io("inspect", &sidecar))?
                        .len()
                }
                _ => 0,
            };
            total
                .checked_add(primary_bytes)
                .and_then(|value| value.checked_add(sidecar_bytes))
                .ok_or(Error::WikiSizeOverflow)
        })?;

        if total_bytes > MAX_WIKI_BYTES {
            return Err(Error::WikiTooLarge {
                limit_mib: MAX_WIKI_BYTES / 1024 / 1024,
            });
        }

        let mut documents = Vec::with_capacity(paths.len());
        let mut failures = Vec::new();
        for path in paths {
            let reported = path.clone();
            match read(path) {
                Ok(document) => documents.push(document),
                Err(source) => failures.push(ValidationError::Unreadable {
                    path: reported,
                    source,
                }),
            }
        }

        documents.sort_by(|left, right| {
            left.metadata
                .title
                .cmp(&right.metadata.title)
                .then_with(|| left.metadata.slug.cmp(&right.metadata.slug))
                .then_with(|| left.path.cmp(&right.path))
        });

        Ok((documents, failures))
    }

    pub fn documents(&self) -> Result<Vec<Document>> {
        let (documents, failures) = self.load()?;
        if failures.is_empty() {
            Ok(documents)
        } else {
            Err(Error::Invalid(failures))
        }
    }

    /// Documents that parsed and individually validated, plus a warning for each one
    /// left out. Retrieval commands use this so one broken file cannot hide the wiki.
    pub fn readable_documents(&self) -> Result<(Vec<Document>, Vec<ValidationError>)> {
        let (documents, mut warnings) = self.load()?;
        let mut readable = Vec::with_capacity(documents.len());

        for document in documents {
            let mut errors = validate_metadata(&document, &self.root);
            if errors.is_empty() {
                readable.push(document);
            } else {
                warnings.append(&mut errors);
            }
        }

        Ok((readable, warnings))
    }

    pub fn read_document(&self, path: PathBuf) -> Result<Document> {
        let format = Format::from_path(&path)
            .ok_or_else(|| Error::UnsupportedDocument { path: path.clone() })?;
        let raw = read_regular_file(&path)?;

        let (metadata, content) = if format == Format::Markdown {
            parse_markdown(&path, &raw)?
        } else {
            let metadata_path = sidecar_path(&path);
            let metadata_raw = read_regular_file(&metadata_path)?;
            let metadata =
                toml::from_str(&metadata_raw).map_err(|source| Error::InvalidSidecar {
                    path: metadata_path,
                    source,
                })?;
            (metadata, raw)
        };

        Ok(Document {
            metadata,
            path,
            content,
            format,
        })
    }

    /// Looks a document up among everything that parsed, without requiring it — or the
    /// rest of the wiki — to validate. `edit` uses this so a document can still be
    /// opened precisely when it has become invalid and most needs repairing. A document
    /// too broken to parse has no readable slug and cannot be found this way.
    pub fn find_parsed(&self, slug: &str) -> Result<(Document, Vec<ValidationError>)> {
        let (documents, mut diagnostics) = self.load()?;
        let mut matches = documents
            .into_iter()
            .filter(|document| document.metadata.slug == slug);

        let document = matches.next().ok_or_else(|| Error::UnknownSlug {
            slug: slug.to_owned(),
        })?;
        if matches.next().is_some() {
            return Err(Error::AmbiguousSlug {
                slug: slug.to_owned(),
            });
        }
        diagnostics.extend(validate_metadata(&document, &self.root));

        Ok((document, diagnostics))
    }

    /// The file `edit` should open for `slug`. Prefers a document that parsed;
    /// otherwise falls back to a file whose name implies the slug but whose contents
    /// could not be parsed, which is the only way to reach a document too damaged to
    /// name itself.
    pub fn find_editable(&self, slug: &str) -> Result<(PathBuf, Vec<ValidationError>)> {
        let (documents, diagnostics) = self.load()?;
        let mut matches = documents
            .iter()
            .filter(|document| document.metadata.slug == slug);

        if let Some(document) = matches.next() {
            if matches.next().is_some() {
                return Err(Error::AmbiguousSlug {
                    slug: slug.to_owned(),
                });
            }
            return Ok((document.path.clone(), diagnostics));
        }

        let mut unparsed = diagnostics
            .iter()
            .filter_map(|diagnostic| match diagnostic {
                ValidationError::Unreadable { path, .. } if file_stem(path) == slug => Some(path),
                _ => None,
            });
        let path = unparsed
            .next()
            .ok_or_else(|| Error::UnknownSlug {
                slug: slug.to_owned(),
            })?
            .clone();
        if unparsed.next().is_some() {
            return Err(Error::AmbiguousSlug {
                slug: slug.to_owned(),
            });
        }

        Ok((path, diagnostics))
    }

    pub fn create_template(
        &self,
        title: &str,
        kind: Kind,
        domain: &str,
        format: Format,
    ) -> Result<Document> {
        let domain = slugify(domain);
        let slug = slugify(title);

        if title.trim().chars().count() > MAX_TITLE_CHARS {
            return Err(Error::FieldTooLong {
                field: Field::Title,
                max: MAX_TITLE_CHARS,
            });
        }
        if title.chars().any(char::is_control) {
            return Err(Error::TitleControlCharacters);
        }
        if domain.is_empty() {
            return Err(Error::FieldHasNoWordCharacter {
                field: Field::Domain,
            });
        }
        if slug.is_empty() {
            return Err(Error::FieldHasNoWordCharacter {
                field: Field::Title,
            });
        }
        if domain.chars().count() > MAX_IDENTIFIER_CHARS {
            return Err(Error::FieldTooLong {
                field: Field::Domain,
                max: MAX_IDENTIFIER_CHARS,
            });
        }
        if slug.chars().count() > MAX_IDENTIFIER_CHARS {
            return Err(Error::FieldTooLong {
                field: Field::Slug,
                max: MAX_IDENTIFIER_CHARS,
            });
        }

        if self
            .documents()?
            .iter()
            .any(|document| document.metadata.slug == slug)
        {
            return Err(Error::SlugExists { slug });
        }

        let kind_directory = self.root.join(kind.directory());
        ensure_directory(&kind_directory)?;
        let directory = kind_directory.join(&domain);
        ensure_directory(&directory)?;
        ensure_within(&self.root, &directory)?;

        let path = directory.join(format!("{slug}.{}", format.extension()));
        if path.exists() {
            return Err(Error::AlreadyExists { path });
        }

        let metadata = Metadata {
            title: title.trim().to_owned(),
            summary: String::new(),
            tags: Vec::new(),
            kind,
            domain,
            slug,
        };

        let content = write_template(&path, format, &metadata)?;

        Ok(Document {
            metadata,
            path,
            content,
            format,
        })
    }

    pub fn validate(&self) -> std::result::Result<Vec<Document>, Vec<ValidationError>> {
        let (documents, mut errors) = self.load().map_err(|error| vec![error.into()])?;
        let mut slugs: HashMap<&str, &Path> = HashMap::new();

        for document in &documents {
            errors.extend(validate_metadata(document, &self.root));
            if let Some(previous) = slugs.insert(&document.metadata.slug, &document.path) {
                errors.push(ValidationError::DuplicateSlug {
                    slug: document.metadata.slug.clone(),
                    path: document.path.clone(),
                    previous: previous.to_path_buf(),
                });
            }
        }

        let known: HashSet<_> = documents
            .iter()
            .map(|document| document.metadata.slug.as_str())
            .collect();
        for document in &documents {
            for link in document.links() {
                if !known.contains(link.as_str()) {
                    errors.push(ValidationError::UnknownLink {
                        path: document.path.clone(),
                        slug: link,
                    });
                }
            }
        }

        if errors.is_empty() {
            Ok(documents)
        } else {
            Err(errors)
        }
    }

    pub fn remove(&self, slug: &str) -> Result<PathBuf> {
        let documents = self.valid_documents()?;

        let document = documents
            .iter()
            .find(|document| document.metadata.slug == slug)
            .ok_or_else(|| Error::UnknownSlug {
                slug: slug.to_owned(),
            })?;
        let backlinks: Vec<_> = documents
            .iter()
            .filter(|candidate| candidate.metadata.slug != slug)
            .filter(|candidate| candidate.links().iter().any(|link| link == slug))
            .map(|candidate| candidate.metadata.slug.as_str())
            .collect();
        if !backlinks.is_empty() {
            return Err(Error::LinkedFrom {
                slug: slug.to_owned(),
                sources: backlinks.into_iter().map(str::to_owned).collect(),
            });
        }

        let path = document.path.clone();
        self.discard(document)?;

        Ok(path)
    }

    pub fn commit(&self, document: &Document) -> Result<Option<String>> {
        let pending = document.pending_path();
        let record = read_transaction_record(&pending)?;
        validate_transaction_record(&pending, &record)?;

        sync_transaction_artifacts(
            document
                .path
                .parent()
                .ok_or_else(|| Error::NoParentDirectory {
                    path: document.path.clone(),
                })?,
            &record,
        )?;

        let content = toml::to_string_pretty(&record)?;
        let committed = document.committed_path();
        write_artifacts(&[(&committed, content.as_bytes())])?;
        fs::remove_file(&pending).map_err(Error::io("commit", &document.path))?;

        let parent = document
            .path
            .parent()
            .ok_or_else(|| Error::NoParentDirectory {
                path: document.path.clone(),
            })?;

        if let Err(err) = sync_directory(parent) {
            return Ok(Some(format!(
                "document was committed, but pending-marker cleanup was not durably synced: {err}"
            )));
        }

        fs::remove_file(&committed).map_err(Error::io("clean up", &committed))?;

        Ok(sync_directory(parent).err().map(|err| {
            format!(
                "document was committed, but commit-marker cleanup was not durably synced: {err}"
            )
        }))
    }

    pub fn discard(&self, document: &Document) -> Result<()> {
        let parent = document
            .path
            .parent()
            .ok_or_else(|| Error::NoParentDirectory {
                path: document.path.clone(),
            })?;
        let staging = create_staging_directory(parent, &document.metadata.slug)?;

        let staged_document =
            staging.join(document.path.file_name().ok_or_else(|| Error::NoFileName {
                path: document.path.clone(),
            })?);
        fs::rename(&document.path, &staged_document).map_err(Error::io("stage", &document.path))?;

        if let Some(sidecar) = document.sidecar_path() {
            let staged_sidecar =
                staging.join(sidecar.file_name().ok_or_else(|| Error::NoFileName {
                    path: sidecar.clone(),
                })?);
            if let Err(source) = fs::rename(&sidecar, staged_sidecar) {
                let rollback = fs::rename(&staged_document, &document.path);
                let _ = fs::remove_dir(&staging);
                return Err(match rollback {
                    Ok(()) => Error::io("stage", sidecar)(source),
                    Err(rollback) => Error::StageFailedAfterRollback {
                        path: sidecar,
                        source,
                        staging,
                        rollback,
                    },
                });
            }
        }

        let pending = document.pending_path();
        if pending.exists() {
            let staged_pending =
                staging.join(pending.file_name().ok_or_else(|| Error::NoFileName {
                    path: pending.clone(),
                })?);
            fs::rename(&pending, staged_pending).map_err(Error::io("stage", &pending))?;
        }

        fs::remove_dir_all(&staging).map_err(|source| Error::CleanupFailed {
            staging: staging.clone(),
            source,
        })
    }

    pub fn quarantine(&self, document: &Document) -> Result<PathBuf> {
        let drafts = self.root.join(DRAFTS_NAME);
        ensure_directory(&drafts)?;

        let staging = create_staging_directory(&drafts, &document.metadata.slug)?;
        let mut staged_document = None;

        if fs::symlink_metadata(&document.path).is_ok() {
            let staged =
                staging.join(document.path.file_name().ok_or_else(|| Error::NoFileName {
                    path: document.path.clone(),
                })?);
            fs::rename(&document.path, &staged).map_err(Error::io("quarantine", &document.path))?;
            staged_document = Some(staged);
        }

        let mut staged_sidecar = false;
        if let Some(sidecar) = document.sidecar_path() {
            if fs::symlink_metadata(&sidecar).is_ok() {
                let staged =
                    staging.join(sidecar.file_name().ok_or_else(|| Error::NoFileName {
                        path: sidecar.clone(),
                    })?);
                if let Err(source) = fs::rename(&sidecar, staged) {
                    let rollback = staged_document
                        .as_ref()
                        .map(|path| fs::rename(path, &document.path))
                        .transpose();
                    let _ = fs::remove_dir(&staging);
                    return Err(match rollback {
                        Ok(_) => Error::io("quarantine", sidecar)(source),
                        Err(rollback) => Error::QuarantineFailedAfterRollback {
                            path: sidecar,
                            source,
                            staging,
                            rollback,
                        },
                    });
                }
                staged_sidecar = true;
            }
        }

        let pending = document.pending_path();
        if pending.exists() {
            let staged = staging.join(pending.file_name().ok_or_else(|| Error::NoFileName {
                path: pending.clone(),
            })?);
            fs::rename(&pending, staged).map_err(Error::io("quarantine", &pending))?;
            staged_sidecar = true;
        }

        if staged_document.is_none() && !staged_sidecar {
            let _ = fs::remove_dir(&staging);
            return Err(Error::NoDraftArtifacts);
        }

        Ok(staging)
    }

    /// Drafts preserved under `.lore-drafts` by an interrupted or abandoned edit.
    /// Nothing else reports these, so without a way to list them they accumulate
    /// unseen.
    pub fn drafts(&self) -> Result<Vec<Draft>> {
        let root = self.root.join(DRAFTS_NAME);
        let entries = match fs::read_dir(&root) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(Error::io("read", &root)(err)),
        };

        let mut drafts = Vec::new();
        for entry in entries {
            let entry = entry.map_err(Error::io("read", &root))?;
            let path = entry.path();
            if !entry
                .file_type()
                .map_err(Error::io("inspect", &path))?
                .is_dir()
            {
                continue;
            }

            let mut files: Vec<String> = fs::read_dir(&path)
                .map_err(Error::io("read", &path))?
                .flatten()
                .map(|file| file.file_name().to_string_lossy().into_owned())
                .collect();
            files.sort();
            drafts.push(Draft { path, files });
        }
        drafts.sort_by(|left, right| left.path.cmp(&right.path));

        Ok(drafts)
    }

    /// Removes every preserved draft, returning how many were removed.
    pub fn discard_drafts(&self) -> Result<usize> {
        let drafts = self.drafts()?;
        for draft in &drafts {
            fs::remove_dir_all(&draft.path).map_err(Error::io("remove", &draft.path))?;
        }

        Ok(drafts.len())
    }

    pub fn has_artifacts(&self, document: &Document) -> bool {
        fs::symlink_metadata(&document.path).is_ok()
            || fs::symlink_metadata(document.pending_path()).is_ok()
            || document
                .sidecar_path()
                .is_some_and(|path| fs::symlink_metadata(path).is_ok())
    }

    fn valid_documents(&self) -> Result<Vec<Document>> {
        self.validate().map_err(Error::Invalid)
    }
}

fn collect_documents(directory: &Path, output: &mut Vec<PathBuf>) -> Result<()> {
    if !directory.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(directory).map_err(Error::io("read", directory))? {
        let entry = entry.map_err(Error::io("read", directory))?;
        let path = entry.path();
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let file_type = entry.file_type().map_err(Error::io("inspect", &path))?;
        if file_type.is_symlink() {
            return Err(Error::SymlinkInWiki { path });
        }

        if file_type.is_dir() {
            collect_documents(&path, output)?;
        } else if file_type.is_file() && Format::from_path(&path).is_some() {
            output.push(path);
        }
    }
    Ok(())
}

fn parse_markdown(path: &Path, raw: &str) -> Result<(Metadata, String)> {
    let rest = raw
        .strip_prefix("---\n")
        .or_else(|| raw.strip_prefix("---\r\n"))
        .ok_or_else(|| Error::MissingFrontmatter {
            path: path.to_path_buf(),
        })?;

    let (frontmatter, body) =
        split_frontmatter(rest).ok_or_else(|| Error::UnterminatedFrontmatter {
            path: path.to_path_buf(),
        })?;

    let metadata =
        serde_yaml_ng::from_str(&without_carriage_returns(frontmatter)).map_err(|source| {
            Error::InvalidFrontmatter {
                path: path.to_path_buf(),
                source,
            }
        })?;

    Ok((metadata, body.to_owned()))
}

/// YAML parsing trips over the carriage returns a CRLF editor leaves behind, so they
/// are removed before the frontmatter is handed to the parser. The body keeps whatever
/// line endings the author used.
fn without_carriage_returns(value: &str) -> Cow<'_, str> {
    if value.contains('\r') {
        Cow::Owned(value.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(value)
    }
}

/// Splits frontmatter from body at the closing `---`, accepting either line ending so
/// a document written by a CRLF editor still parses.
fn split_frontmatter(rest: &str) -> Option<(&str, &str)> {
    let lf = rest.split_once("\n---\n");
    let crlf = rest.split_once("\r\n---\r\n");
    match (lf, crlf) {
        (Some(lf), Some(crlf)) => Some(if lf.0.len() <= crlf.0.len() { lf } else { crlf }),
        (found, None) | (None, found) => found,
    }
}

fn write_template(path: &Path, format: Format, metadata: &Metadata) -> Result<String> {
    let content = match format {
        Format::Markdown => {
            let frontmatter = serde_yaml_ng::to_string(metadata)?;
            format!("---\n{frontmatter}---\n\n# {}\n\n", metadata.title)
        }
        Format::Text | Format::Html => {
            if format == Format::Html {
                format!(
                    "<!doctype html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\"><title>{}</title></head>\n<body>\n<h1>{}</h1>\n\n</body>\n</html>\n",
                    escape_html(&metadata.title),
                    escape_html(&metadata.title)
                )
            } else {
                format!(
                    "{}\n{}\n\n",
                    metadata.title,
                    "=".repeat(metadata.title.len())
                )
            }
        }
    };

    let sidecar = if format == Format::Markdown {
        None
    } else {
        Some(toml::to_string_pretty(metadata)?)
    };

    let transaction = transaction_record(path, format)?;
    let pending_content = toml::to_string_pretty(&transaction)?;

    if let Some(sidecar) = &sidecar {
        let metadata_path = sidecar_path(path);
        let pending = pending_path(path);
        write_artifacts(&[
            (&pending, pending_content.as_bytes()),
            (&metadata_path, sidecar.as_bytes()),
            (path, content.as_bytes()),
        ])?;
    } else {
        let pending = pending_path(path);
        write_artifacts(&[
            (&pending, pending_content.as_bytes()),
            (path, content.as_bytes()),
        ])?;
    }

    Ok(content)
}

fn validate_metadata(document: &Document, root: &Path) -> Vec<ValidationError> {
    let metadata = &document.metadata;
    let path = &document.path;
    let mut errors = Vec::new();

    for (field, value, max) in [
        (Field::Title, metadata.title.as_str(), MAX_TITLE_CHARS),
        (Field::Summary, metadata.summary.as_str(), MAX_SUMMARY_CHARS),
        (
            Field::Domain,
            metadata.domain.as_str(),
            MAX_IDENTIFIER_CHARS,
        ),
        (Field::Slug, metadata.slug.as_str(), MAX_IDENTIFIER_CHARS),
    ] {
        if value.trim().is_empty() {
            errors.push(ValidationError::EmptyField {
                path: path.clone(),
                field,
            });
        }
        if value.chars().count() > max {
            errors.push(ValidationError::FieldTooLong {
                path: path.clone(),
                field,
                max,
            });
        }
        if value.chars().any(char::is_control) {
            errors.push(ValidationError::ControlCharacters {
                path: path.clone(),
                field,
            });
        }
    }

    if metadata.tags.len() > MAX_TAGS {
        errors.push(ValidationError::TooManyTags {
            path: path.clone(),
            max: MAX_TAGS,
        });
    }

    for tag in &metadata.tags {
        if tag.trim().is_empty() {
            errors.push(ValidationError::EmptyTag { path: path.clone() });
        }
        if tag.chars().count() > MAX_TAG_CHARS {
            errors.push(ValidationError::TagTooLong {
                path: path.clone(),
                max: MAX_TAG_CHARS,
            });
        }
        if tag.chars().any(char::is_control) {
            errors.push(ValidationError::TagControlCharacters { path: path.clone() });
        }
    }

    if slugify(&metadata.slug) != metadata.slug {
        errors.push(ValidationError::InvalidSlug {
            path: path.clone(),
            slug: metadata.slug.clone(),
        });
    }
    if slugify(&metadata.domain) != metadata.domain {
        errors.push(ValidationError::InvalidDomain {
            path: path.clone(),
            domain: metadata.domain.clone(),
        });
    }

    let expected = root
        .join(metadata.kind.directory())
        .join(&metadata.domain)
        .join(format!("{}.{}", metadata.slug, document.format.extension()));
    if *path != expected {
        errors.push(ValidationError::PathMismatch {
            path: path.clone(),
            expected,
        });
    }

    errors
}

fn ensure_directory(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(Error::DirectorySymlink {
            path: path.to_path_buf(),
        }),
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(Error::NotADirectory {
            path: path.to_path_buf(),
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .ok_or_else(|| Error::NoParentDirectory {
                    path: path.to_path_buf(),
                })?;
            ensure_directory(parent)?;
            match fs::create_dir(path) {
                Ok(()) => sync_directory(parent),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    ensure_directory(path)
                }
                Err(err) => Err(Error::io("create", path)(err)),
            }
        }
        Err(err) => Err(Error::io("inspect", path)(err)),
    }
}

fn ensure_existing_directory(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(Error::WikiDirectorySymlink {
            path: path.to_path_buf(),
        }),
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(Error::WikiPathNotDirectory {
            path: path.to_path_buf(),
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(Error::WikiNotInitialized {
            path: path.to_path_buf(),
        }),
        Err(err) => Err(Error::io("inspect", path)(err)),
    }
}

fn validate_marker(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::MarkerMissing {
                path: path.to_path_buf(),
            });
        }
        Err(source) => {
            return Err(Error::MarkerInspect {
                path: path.to_path_buf(),
                source,
            });
        }
        Ok(_) => {}
    }

    let raw = read_regular_file(path).map_err(|source| Error::MarkerRead {
        path: path.to_path_buf(),
        source: Box::new(source),
    })?;
    let marker: Marker = toml::from_str(&raw).map_err(|source| Error::MarkerMalformed {
        path: path.to_path_buf(),
        source,
    })?;

    if marker.version == MARKER_VERSION {
        Ok(())
    } else {
        Err(Error::MarkerVersion {
            version: marker.version,
            path: path.to_path_buf(),
        })
    }
}

fn recover_interrupted_writes(
    root: &Path,
    directory: &Path,
    cleanup_artifacts: bool,
) -> Result<()> {
    let committed: Vec<_> = fs::read_dir(directory)
        .map_err(Error::io("read", directory))?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            transaction_slug(&name, COMMITTED_SUFFIX).map(|slug| (entry.path(), slug.to_owned()))
        })
        .collect();

    for (marker, slug) in committed {
        recover_committed_document(directory, &marker, &slug)?;
    }

    let pending: Vec<_> = fs::read_dir(directory)
        .map_err(Error::io("read", directory))?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            transaction_slug(&name, PENDING_SUFFIX).map(|slug| (entry.path(), slug.to_owned()))
        })
        .collect();

    for (marker, slug) in pending {
        recover_pending_document(root, directory, &marker, &slug)?;
    }

    for entry in fs::read_dir(directory).map_err(Error::io("read", directory))? {
        let entry = entry.map_err(Error::io("read", directory))?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let file_type = entry.file_type().map_err(Error::io("inspect", &path))?;
        if file_type.is_dir() {
            if !name.starts_with('.') {
                recover_interrupted_writes(root, &path, cleanup_artifacts)?;
            }
            continue;
        }

        if !cleanup_artifacts {
            continue;
        }
        if !file_type.is_file() {
            continue;
        }

        if is_write_temporary(&name) {
            fs::remove_file(&path).map_err(Error::io("remove", &path))?;
            continue;
        }
        if name != MARKER_NAME && name.starts_with('.') && name.ends_with(".lore.toml") {
            let slug = name
                .strip_prefix('.')
                .and_then(|value| value.strip_suffix(".lore.toml"))
                .unwrap_or("");
            let has_document = ["txt", "html", "htm"]
                .iter()
                .any(|extension| directory.join(format!("{slug}.{extension}")).is_file());
            if !has_document {
                fs::remove_file(&path).map_err(Error::io("remove", &path))?;
            }
            continue;
        }

        if matches!(Format::from_path(&path), Some(Format::Text | Format::Html))
            && !sidecar_path(&path).is_file()
        {
            let drafts = root.join(DRAFTS_NAME);
            ensure_directory(&drafts)?;

            let slug = path
                .file_stem()
                .map(|value| value.to_string_lossy())
                .unwrap_or_default();
            let staging = create_staging_directory(&drafts, &slug)?;
            let recovered = staging.join(
                path.file_name()
                    .ok_or_else(|| Error::NoFileName { path: path.clone() })?,
            );
            fs::rename(&path, &recovered).map_err(Error::io("recover", &path))?;
            sync_directory(directory)?;
            sync_directory(&staging)?;
        }
    }
    Ok(())
}

fn transaction_slug<'a>(name: &'a str, suffix: &str) -> Option<&'a str> {
    name.strip_prefix('.')?.strip_suffix(suffix)
}

fn recover_committed_document(directory: &Path, marker: &Path, slug: &str) -> Result<()> {
    let record = read_transaction_record(marker)?;
    if transaction_slug(
        &marker
            .file_name()
            .map(|value| value.to_string_lossy())
            .unwrap_or_default(),
        COMMITTED_SUFFIX,
    ) != Some(slug)
    {
        return Err(Error::CommitMarkerMismatch {
            path: marker.to_path_buf(),
        });
    }

    sync_transaction_artifacts(directory, &record)?;

    let pending = directory.join(format!(".{slug}{PENDING_SUFFIX}"));
    if pending.exists() {
        fs::remove_file(&pending).map_err(Error::io("remove", &pending))?;
        sync_directory(directory)?;
    }

    fs::remove_file(marker).map_err(Error::io("remove", marker))?;

    sync_directory(directory)
}

fn recover_pending_document(
    root: &Path,
    directory: &Path,
    marker: &Path,
    slug: &str,
) -> Result<()> {
    let record = read_transaction_record(marker)?;
    if transaction_slug(
        &marker
            .file_name()
            .map(|value| value.to_string_lossy())
            .unwrap_or_default(),
        PENDING_SUFFIX,
    ) != Some(slug)
    {
        return Err(Error::PendingMarkerMismatch {
            path: marker.to_path_buf(),
        });
    }

    let drafts = root.join(DRAFTS_NAME);
    ensure_directory(&drafts)?;
    let staging = drafts.join(format!("pending-{}", record.id));
    ensure_directory(&staging)?;

    let mut artifact_names = vec![record.primary.clone()];
    if let Some(sidecar) = &record.sidecar {
        artifact_names.push(sidecar.clone());
    }

    for name in artifact_names {
        move_or_resume(&directory.join(&name), &staging.join(&name))?;
    }

    sync_directory(directory)?;
    sync_directory(&staging)?;

    let recovered_marker = staging.join(marker.file_name().ok_or_else(|| Error::NoFileName {
        path: marker.to_path_buf(),
    })?);
    move_or_resume(marker, &recovered_marker)?;

    sync_directory(directory)?;
    sync_directory(&staging)
}

fn move_or_resume(source: &Path, destination: &Path) -> Result<()> {
    match (
        fs::symlink_metadata(source).is_ok(),
        fs::symlink_metadata(destination).is_ok(),
    ) {
        (true, false) => fs::rename(source, destination).map_err(Error::io("recover", source)),
        (false, true) | (false, false) => Ok(()),
        (true, true) => Err(Error::RecoveryConflict {
            source_path: source.to_path_buf(),
            destination: destination.to_path_buf(),
        }),
    }
}

fn is_write_temporary(name: &str) -> bool {
    if !name.starts_with('.') {
        return false;
    }
    let Some((target, suffix)) = name.rsplit_once(".lore-write-") else {
        return false;
    };
    if target.len() <= 1 {
        return false;
    }

    let mut identifiers = suffix.split('-');
    matches!(
        (identifiers.next(), identifiers.next(), identifiers.next()),
        (Some(process), Some(sequence), None)
            if !process.is_empty()
                && process.bytes().all(|byte| byte.is_ascii_digit())
                && !sequence.is_empty()
                && sequence.bytes().all(|byte| byte.is_ascii_digit())
    )
}

fn read_regular_file(path: &Path) -> Result<String> {
    let metadata = fs::symlink_metadata(path).map_err(Error::io("inspect", path))?;
    if metadata.file_type().is_symlink() {
        return Err(Error::SymlinkInWiki {
            path: path.to_path_buf(),
        });
    }
    if !metadata.is_file() {
        return Err(Error::NotARegularFile {
            path: path.to_path_buf(),
        });
    }
    if metadata.len() > MAX_DOCUMENT_BYTES {
        return Err(Error::DocumentTooLarge {
            path: path.to_path_buf(),
            limit_mib: MAX_DOCUMENT_BYTES / 1024 / 1024,
        });
    }

    fs::read_to_string(path).map_err(Error::io("read", path))
}

fn ensure_within(root: &Path, path: &Path) -> Result<()> {
    let canonical_root = fs::canonicalize(root).map_err(Error::io("resolve", root))?;
    let canonical_path = fs::canonicalize(path).map_err(Error::io("resolve", path))?;

    if canonical_path.starts_with(&canonical_root) {
        Ok(())
    } else {
        Err(Error::PathEscapesRoot {
            path: canonical_path,
        })
    }
}

fn write_artifacts(artifacts: &[(&Path, &[u8])]) -> Result<()> {
    let mut parents: Vec<_> = artifacts
        .iter()
        .filter_map(|(path, _)| path.parent().map(Path::to_path_buf))
        .collect();
    parents.sort_unstable();
    parents.dedup();
    for parent in &parents {
        sync_directory(parent)?;
    }

    let mut temporary_files = Vec::with_capacity(artifacts.len());
    for (target, content) in artifacts {
        match write_temporary_file(target, content) {
            Ok(path) => temporary_files.push(path),
            Err(err) => {
                for path in temporary_files {
                    let _ = fs::remove_file(path);
                }
                return Err(err);
            }
        }
    }

    for (target, _) in artifacts {
        if target.exists() {
            for path in temporary_files {
                let _ = fs::remove_file(path);
            }
            return Err(Error::AlreadyExists {
                path: target.to_path_buf(),
            });
        }
    }

    let mut published = Vec::with_capacity(artifacts.len());

    for ((target, _), temporary) in artifacts.iter().zip(&temporary_files) {
        if let Err(err) = fs::rename(temporary, target) {
            for path in published {
                let _ = fs::remove_file(path);
            }
            for path in temporary_files {
                let _ = fs::remove_file(path);
            }
            return Err(Error::io("publish", *target)(err));
        }
        published.push(*target);
    }

    for path in temporary_files {
        let _ = fs::remove_file(path);
    }

    for parent in &parents {
        if let Err(sync_error) = sync_directory(parent) {
            let mut rollback_errors = Vec::new();

            for target in published.iter().rev() {
                if let Err(err) = fs::remove_file(target) {
                    rollback_errors.push(format!("could not remove {}: {err}", target.display()));
                }
            }

            for directory in &parents {
                let _ = sync_directory(directory);
            }

            return Err(if rollback_errors.is_empty() {
                Error::PublishRolledBack {
                    path: parent.clone(),
                    source: Box::new(sync_error),
                }
            } else {
                Error::PublishRollbackIncomplete {
                    path: parent.clone(),
                    source: Box::new(sync_error),
                    failures: rollback_errors,
                }
            });
        }
    }
    Ok(())
}

fn sync_directory(path: &Path) -> Result<()> {
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(Error::io("sync directory", path))
}

fn write_temporary_file(target: &Path, content: &[u8]) -> Result<PathBuf> {
    let parent = target.parent().ok_or_else(|| Error::NoParentDirectory {
        path: target.to_path_buf(),
    })?;
    let name = target
        .file_name()
        .ok_or_else(|| Error::NoFileName {
            path: target.to_path_buf(),
        })?
        .to_string_lossy();

    for _ in 0..100 {
        let sequence = NEXT_TEMPORARY_FILE.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!(
            ".{name}.lore-write-{}-{sequence}",
            std::process::id()
        ));
        let mut file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(Error::io("create temporary file", temporary)(err)),
        };
        if let Err(err) = file.write_all(content) {
            drop(file);
            let _ = fs::remove_file(&temporary);
            return Err(Error::io("write temporary file", temporary)(err));
        }
        if let Err(err) = file.sync_all() {
            drop(file);
            let _ = fs::remove_file(&temporary);
            return Err(Error::io("sync temporary file", temporary)(err));
        }
        return Ok(temporary);
    }

    Err(Error::TemporaryFileExhausted {
        path: target.to_path_buf(),
    })
}

fn create_staging_directory(parent: &Path, slug: &str) -> Result<PathBuf> {
    for _ in 0..100 {
        let sequence = NEXT_STAGING_DIRECTORY.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(
            ".lore-delete-{slug}-{}-{sequence}",
            std::process::id()
        ));
        match fs::create_dir(&path) {
            Ok(()) => {
                sync_directory(parent)?;
                return Ok(path);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(Error::io("create", path)(err)),
        }
    }
    Err(Error::StagingExhausted {
        path: parent.to_path_buf(),
    })
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The files an editor should open for the document at `path`: the document itself
/// and, for text and HTML, its metadata sidecar.
pub fn editor_paths(path: &Path) -> Vec<PathBuf> {
    let mut paths = vec![path.to_path_buf()];
    if matches!(Format::from_path(path), Some(Format::Text | Format::Html)) {
        paths.push(sidecar_path(path));
    }

    paths
}

fn sidecar_path(path: &Path) -> PathBuf {
    let name = path
        .file_stem()
        .map(|stem| stem.to_string_lossy())
        .unwrap_or_default();
    path.with_file_name(format!(".{name}.lore.toml"))
}

fn pending_path(path: &Path) -> PathBuf {
    let name = path
        .file_stem()
        .map(|stem| stem.to_string_lossy())
        .unwrap_or_default();
    path.with_file_name(format!(".{name}{PENDING_SUFFIX}"))
}

fn committed_path(path: &Path) -> PathBuf {
    let name = path
        .file_stem()
        .map(|stem| stem.to_string_lossy())
        .unwrap_or_default();
    path.with_file_name(format!(".{name}{COMMITTED_SUFFIX}"))
}

fn transaction_record(path: &Path, format: Format) -> Result<TransactionRecord> {
    let primary = path
        .file_name()
        .ok_or_else(|| Error::NoFileName {
            path: path.to_path_buf(),
        })?
        .to_string_lossy()
        .into_owned();
    let sidecar = (format != Format::Markdown).then(|| {
        sidecar_path(path)
            .file_name()
            .expect("sidecar path always has a file name")
            .to_string_lossy()
            .into_owned()
    });
    Ok(TransactionRecord {
        version: TRANSACTION_VERSION,
        id: Uuid::new_v4().simple().to_string(),
        primary,
        sidecar,
    })
}

fn read_transaction_record(path: &Path) -> Result<TransactionRecord> {
    let raw = read_regular_file(path)?;
    let record: TransactionRecord =
        toml::from_str(&raw).map_err(|source| Error::TransactionMarker {
            path: path.to_path_buf(),
            source,
        })?;
    validate_transaction_record(path, &record)?;
    Ok(record)
}

fn validate_transaction_record(path: &Path, record: &TransactionRecord) -> Result<()> {
    if record.version != TRANSACTION_VERSION {
        return Err(Error::TransactionVersion {
            version: record.version,
            path: path.to_path_buf(),
        });
    }
    let valid_id = record.id.len() == 32 && record.id.bytes().all(|byte| byte.is_ascii_hexdigit());
    if !valid_id {
        return Err(Error::TransactionId {
            path: path.to_path_buf(),
        });
    }

    let primary = Path::new(&record.primary);
    if primary.file_name() != Some(primary.as_os_str()) || Format::from_path(primary).is_none() {
        return Err(Error::TransactionPrimary {
            path: path.to_path_buf(),
        });
    }

    let slug = primary
        .file_stem()
        .map(|value| value.to_string_lossy())
        .unwrap_or_default();
    let marker_name = path
        .file_name()
        .map(|value| value.to_string_lossy())
        .unwrap_or_default();
    let marker_slug = marker_name
        .strip_prefix('.')
        .and_then(|name| {
            name.strip_suffix(PENDING_SUFFIX)
                .or_else(|| name.strip_suffix(COMMITTED_SUFFIX))
        })
        .unwrap_or("");

    if slug != marker_slug {
        return Err(Error::TransactionSlugMismatch {
            path: path.to_path_buf(),
        });
    }

    let expected_sidecar = match Format::from_path(primary) {
        Some(Format::Text | Format::Html) => Some(format!(".{slug}.lore.toml")),
        Some(Format::Markdown) => None,
        None => unreachable!(),
    };
    if record.sidecar != expected_sidecar {
        return Err(Error::TransactionSidecarMismatch {
            path: path.to_path_buf(),
        });
    }

    Ok(())
}

fn sync_transaction_artifacts(directory: &Path, record: &TransactionRecord) -> Result<()> {
    sync_regular_file(&directory.join(&record.primary))?;
    if let Some(sidecar) = &record.sidecar {
        sync_regular_file(&directory.join(sidecar))?;
    }
    Ok(())
}

fn sync_regular_file(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path).map_err(Error::io("inspect", path))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(Error::NotARegularFile {
            path: path.to_path_buf(),
        });
    }

    File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(Error::io("sync", path))
}

pub fn slugify(value: &str) -> String {
    let mut output = String::new();
    let mut separator = false;

    for character in value.trim().to_lowercase().chars() {
        if character.is_alphanumeric() {
            if separator && !output.is_empty() {
                output.push('-');
            }
            output.push(character);
            separator = false;
        } else {
            separator = true;
        }
    }

    output
}

fn wiki_links(content: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut remaining = content;

    while let Some(start) = remaining.find("[[") {
        remaining = &remaining[start + 2..];
        let Some(end) = remaining.find("]]") else {
            break;
        };
        let target = remaining[..end].split('|').next().unwrap_or("").trim();
        if !target.is_empty() {
            links.push(target.to_owned());
        }
        remaining = &remaining[end + 2..];
    }

    links
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_WIKI: AtomicU64 = AtomicU64::new(0);

    fn wiki() -> Wiki {
        let unique = NEXT_WIKI.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("lore-model-{}-{unique}", std::process::id()));
        let wiki = Wiki::new(root);
        wiki.initialize().unwrap();
        wiki
    }

    fn valid_document(wiki: &Wiki, title: &str, kind: Kind, domain: &str) -> Document {
        let document = wiki
            .create_template(title, kind, domain, Format::Markdown)
            .unwrap();
        let content = fs::read_to_string(&document.path)
            .unwrap()
            .replace("summary: ''", "summary: Valid summary");
        fs::write(&document.path, content).unwrap();
        document
    }

    #[test]
    fn one_unparsable_document_does_not_hide_the_others() {
        let wiki = wiki();
        valid_document(&wiki, "Deep Modules", Kind::Principle, "architecture");
        let broken = wiki.root().join("principles/architecture/broken.md");
        fs::write(&broken, "no frontmatter here\n").unwrap();

        let (documents, warnings) = wiki.readable_documents().unwrap();
        assert_eq!(
            documents
                .iter()
                .map(|document| document.metadata.slug.as_str())
                .collect::<Vec<_>>(),
            ["deep-modules"]
        );
        assert!(warnings.iter().any(|error| matches!(error, ValidationError::Unreadable { path, source: Error::MissingFrontmatter { .. } } if path.ends_with("broken.md"))));
        assert!(wiki.validate().is_err());
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn validation_reports_every_unreadable_document() {
        let wiki = wiki();
        for name in ["first.md", "second.md"] {
            fs::write(
                wiki.root().join("principles").join(name),
                "no frontmatter\n",
            )
            .unwrap();
        }

        let errors = wiki.validate().unwrap_err();
        assert!(errors.iter().any(|error| matches!(error, ValidationError::Unreadable { path, source: Error::MissingFrontmatter { .. } } if path.ends_with("first.md"))));
        assert!(errors.iter().any(|error| matches!(error, ValidationError::Unreadable { path, source: Error::MissingFrontmatter { .. } } if path.ends_with("second.md"))));
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn readable_lookup_survives_an_unrelated_broken_document() {
        let wiki = wiki();
        valid_document(&wiki, "Typed Errors", Kind::Principle, "rust");
        fs::write(
            wiki.root().join("principles/rust/broken.md"),
            "no frontmatter\n",
        )
        .unwrap();

        let (document, warnings) = wiki.find_parsed("typed-errors").unwrap();
        assert_eq!(document.metadata.slug, "typed-errors");
        assert!(warnings.iter().any(|error| matches!(error, ValidationError::Unreadable { path, source: Error::MissingFrontmatter { .. } } if path.ends_with("broken.md"))));
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn readable_lookup_still_rejects_ambiguous_slugs() {
        let wiki = wiki();
        valid_document(&wiki, "Typed Errors", Kind::Principle, "rust");
        let directory = wiki.root().join("principles/rust");
        fs::write(directory.join("typed-errors.txt"), "Typed Errors\n").unwrap();
        fs::write(
            directory.join(".typed-errors.lore.toml"),
            "title = \"Typed Errors\"\nsummary = \"Duplicate\"\ntags = []\nkind = \"principle\"\ndomain = \"rust\"\nslug = \"typed-errors\"\n",
        )
        .unwrap();

        let error = wiki.find_parsed("typed-errors").unwrap_err();
        assert!(matches!(error, Error::AmbiguousSlug { slug } if slug == "typed-errors"));
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn creates_markdown_in_kind_and_domain_directories() {
        let wiki = wiki();
        let document = wiki
            .create_template(
                "Error Boundaries",
                Kind::Principle,
                "React Patterns",
                Format::Markdown,
            )
            .unwrap();
        assert_eq!(document.metadata.slug, "error-boundaries");
        assert!(document
            .path
            .ends_with("principles/react-patterns/error-boundaries.md"));
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn text_documents_use_hidden_sidecars() {
        let wiki = wiki();
        let document = wiki
            .create_template("Deploy Checklist", Kind::Recipe, "ops", Format::Text)
            .unwrap();
        assert!(document
            .sidecar_path()
            .unwrap()
            .ends_with(".deploy-checklist.lore.toml"));
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn validates_summaries_and_wiki_links() {
        let wiki = wiki();
        let document = wiki
            .create_template(
                "Boundaries",
                Kind::Principle,
                "architecture",
                Format::Markdown,
            )
            .unwrap();
        let content = fs::read_to_string(&document.path)
            .unwrap()
            .replace("summary: ''", "summary: Keep modules deep")
            + "See [[missing-document]].\n";
        fs::write(&document.path, content).unwrap();
        let errors = wiki.validate().unwrap_err();
        assert!(errors.iter().any(|error| matches!(
            error,
            ValidationError::UnknownLink { slug, .. } if slug == "missing-document"
        )));
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn refuses_to_remove_documents_with_backlinks() {
        let wiki = wiki();
        let target = wiki
            .create_template(
                "Deep Modules",
                Kind::Principle,
                "architecture",
                Format::Markdown,
            )
            .unwrap();
        let source = wiki
            .create_template(
                "Module Recipe",
                Kind::Recipe,
                "architecture",
                Format::Markdown,
            )
            .unwrap();
        for document in [&target, &source] {
            let content = fs::read_to_string(&document.path)
                .unwrap()
                .replace("summary: ''", "summary: Useful guidance");
            fs::write(&document.path, content).unwrap();
        }
        let content = fs::read_to_string(&source.path).unwrap() + "\nSee [[deep-modules]].\n";
        fs::write(&source.path, content).unwrap();

        let error = wiki.remove("deep-modules").unwrap_err();
        assert!(matches!(
            error,
            Error::LinkedFrom { ref slug, ref sources }
                if slug == "deep-modules" && sources == &["module-recipe"]
        ));
        assert!(target.path.exists());
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn valid_documents_round_trip_through_the_index() {
        let wiki = wiki();
        let document = wiki
            .create_template("Typed Errors", Kind::Principle, "rust", Format::Markdown)
            .unwrap();
        let content = fs::read_to_string(&document.path)
            .unwrap()
            .replace("summary: ''", "summary: Model failures explicitly");
        fs::write(&document.path, content).unwrap();

        let documents = wiki.validate().unwrap();
        assert_eq!(documents.len(), 1);
        assert_eq!(documents[0].metadata.slug, "typed-errors");
        assert!(document.pending_path().exists());
        wiki.commit(&document).unwrap();
        assert!(!document.pending_path().exists());
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn ambiguous_slugs_block_lookup_and_removal() {
        let wiki = wiki();
        let first = wiki
            .create_template("First", Kind::Principle, "architecture", Format::Markdown)
            .unwrap();
        let second = wiki
            .create_template("Second", Kind::Recipe, "testing", Format::Markdown)
            .unwrap();
        for document in [&first, &second] {
            let content = fs::read_to_string(&document.path)
                .unwrap()
                .replace("summary: ''", "summary: Valid summary");
            fs::write(&document.path, content).unwrap();
        }
        let duplicate = fs::read_to_string(&second.path)
            .unwrap()
            .replace("slug: second", "slug: first");
        fs::write(&second.path, duplicate).unwrap();

        let error = wiki.find_parsed("first").unwrap_err();
        assert!(matches!(error, Error::AmbiguousSlug { ref slug } if slug == "first"));
        assert!(wiki.remove("first").is_err());
        assert!(first.path.exists());
        assert!(second.path.exists());
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn failed_sidecar_staging_restores_primary_document() {
        let wiki = wiki();
        let document = wiki
            .create_template("Checklist", Kind::Recipe, "release", Format::Text)
            .unwrap();
        fs::remove_file(document.sidecar_path().unwrap()).unwrap();

        assert!(wiki.discard(&document).is_err());
        assert!(document.path.exists());
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn rejects_control_characters_in_metadata() {
        let wiki = wiki();
        let document = wiki
            .create_template("Safe Title", Kind::Principle, "security", Format::Markdown)
            .unwrap();
        let content = fs::read_to_string(&document.path)
            .unwrap()
            .replace("title: Safe Title", "title: \"Unsafe\\u001bTitle\"")
            .replace("summary: ''", "summary: Valid summary");
        fs::write(&document.path, content).unwrap();

        let errors = wiki.validate().unwrap_err();
        assert!(errors.iter().any(|error| matches!(
            error,
            ValidationError::ControlCharacters {
                field: Field::Title,
                ..
            }
        )));
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_domain_directories() {
        use std::os::unix::fs::symlink;

        let wiki = wiki();
        let outside = wiki.root().with_extension("outside");
        fs::create_dir(&outside).unwrap();
        symlink(&outside, wiki.root().join("principles/security")).unwrap();

        let error = wiki
            .create_template("Secrets", Kind::Principle, "security", Format::Markdown)
            .unwrap_err();
        // the slug-uniqueness walk reaches the symlink before `ensure_directory` does
        assert!(matches!(error, Error::SymlinkInWiki { ref path } if path.ends_with("security")));
        assert!(fs::read_dir(&outside).unwrap().next().is_none());
        fs::remove_dir_all(wiki.root()).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn opening_a_missing_wiki_does_not_recreate_it() {
        let unique = NEXT_WIKI.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "lore-model-missing-{}-{unique}",
            std::process::id()
        ));
        let wiki = Wiki::new(root.clone());

        let error = wiki.open().unwrap_err();
        assert!(matches!(error, Error::WikiNotInitialized { .. }));
        assert!(!root.exists());
    }

    #[test]
    fn initialization_rejects_an_unmanaged_existing_tree() {
        let unique = NEXT_WIKI.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "lore-model-invalid-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("notes.md"), "No frontmatter\n").unwrap();
        let wiki = Wiki::new(root.clone());

        assert!(wiki.initialize().is_err());
        assert!(!root.join(MARKER_NAME).exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn opening_recovers_orphaned_write_artifacts() {
        let wiki = wiki();
        let directory = wiki.root().join("recipes/recovery");
        fs::create_dir(&directory).unwrap();
        let sidecar = directory.join(".orphan.lore.toml");
        let temporary = directory.join(".orphan.txt.lore-write-123-0");
        let legitimate = directory.join("release.lore-write-notes.md");
        fs::write(&sidecar, "slug = \"orphan\"\n").unwrap();
        fs::write(&temporary, "partial").unwrap();
        fs::write(&legitimate, "User content\n").unwrap();

        wiki.open().unwrap();
        assert!(!sidecar.exists());
        assert!(!temporary.exists());
        assert!(legitimate.exists());
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn opening_quarantines_an_uncommitted_template() {
        let wiki = wiki();
        let document = wiki
            .create_template("Interrupted", Kind::Principle, "recovery", Format::Markdown)
            .unwrap();

        wiki.open().unwrap();
        assert!(!document.path.exists());
        assert!(!document.pending_path().exists());
        assert!(fs::read_dir(wiki.root().join(".lore-drafts"))
            .unwrap()
            .next()
            .is_some());
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn opening_resumes_recovery_with_marker_still_in_source() {
        let wiki = wiki();
        let document = wiki
            .create_template(
                "Interrupted Resume",
                Kind::Principle,
                "recovery",
                Format::Markdown,
            )
            .unwrap();
        let record = read_transaction_record(&document.pending_path()).unwrap();
        let staging = wiki
            .root()
            .join(".lore-drafts")
            .join(format!("pending-{}", record.id));
        fs::create_dir_all(&staging).unwrap();
        fs::rename(
            &document.path,
            staging.join(document.path.file_name().unwrap()),
        )
        .unwrap();

        wiki.open().unwrap();
        assert!(!document.path.exists());
        assert!(!document.pending_path().exists());
        assert!(staging.join(document.path.file_name().unwrap()).exists());
        assert!(staging
            .join(document.pending_path().file_name().unwrap())
            .exists());
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn committed_marker_wins_over_a_stale_pending_marker() {
        let wiki = wiki();
        let document = wiki
            .create_template("Committed", Kind::Principle, "recovery", Format::Markdown)
            .unwrap();
        let content = fs::read_to_string(document.pending_path()).unwrap();
        fs::write(document.committed_path(), content).unwrap();

        wiki.open().unwrap();
        assert!(document.path.exists());
        assert!(!document.pending_path().exists());
        assert!(!document.committed_path().exists());
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn malformed_pending_marker_never_moves_a_committed_document() {
        let wiki = wiki();
        let document = wiki
            .create_template("Safe", Kind::Principle, "recovery", Format::Markdown)
            .unwrap();
        wiki.commit(&document).unwrap();
        fs::write(document.pending_path(), "not a transaction").unwrap();

        assert!(wiki.open().is_err());
        assert!(document.path.exists());
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn opening_quarantines_a_primary_missing_its_sidecar() {
        let wiki = wiki();
        let document = wiki
            .create_template("Interrupted Text", Kind::Recipe, "recovery", Format::Text)
            .unwrap();
        wiki.commit(&document).unwrap();
        fs::remove_file(document.sidecar_path().unwrap()).unwrap();

        wiki.open().unwrap();
        assert!(!document.path.exists());
        assert!(fs::read_dir(wiki.root().join(".lore-drafts"))
            .unwrap()
            .next()
            .is_some());
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn malformed_marker_error_has_a_working_repair_path() {
        let wiki = wiki();
        let marker = wiki.root().join(MARKER_NAME);
        fs::write(&marker, "not valid toml = [").unwrap();

        let error = wiki.open().unwrap_err();
        assert!(matches!(error, Error::MarkerMalformed { .. }));
        // the message must still name the repair path
        assert!(error.to_string().contains("aside, then run `lore init`"));
        fs::remove_file(&marker).unwrap();
        wiki.initialize().unwrap();
        wiki.open().unwrap();
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn marker_repair_recovers_pending_transactions_before_validation() {
        let wiki = wiki();
        let document = wiki
            .create_template("Pending Repair", Kind::Recipe, "recovery", Format::Markdown)
            .unwrap();
        let marker = wiki.root().join(MARKER_NAME);
        fs::write(&marker, "not valid toml = [").unwrap();

        assert!(wiki.open().is_err());
        fs::remove_file(&marker).unwrap();
        wiki.initialize().unwrap();
        assert!(!document.path.exists());
        assert!(!document.pending_path().exists());
        wiki.open().unwrap();
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn rejects_documents_over_the_size_limit_before_reading() {
        let wiki = wiki();
        let document = wiki
            .create_template("Large", Kind::Principle, "limits", Format::Markdown)
            .unwrap();
        let file = OpenOptions::new().write(true).open(&document.path).unwrap();
        file.set_len(MAX_DOCUMENT_BYTES + 1).unwrap();

        let error = wiki.documents().unwrap_err();
        assert!(matches!(
            error,
            Error::Invalid(ref errors)
                if matches!(errors.as_slice(), [ValidationError::Unreadable { source: Error::DocumentTooLarge { .. }, .. }])
        ));
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn aggregate_limit_includes_non_markdown_sidecars() {
        let wiki = wiki();
        let mut sidecars = Vec::new();
        for index in 0..33 {
            let document = wiki
                .create_template(
                    &format!("Sidecar {index}"),
                    Kind::Recipe,
                    "limits",
                    Format::Text,
                )
                .unwrap();
            sidecars.push(document.sidecar_path().unwrap());
        }
        for sidecar in sidecars {
            let file = OpenOptions::new().write(true).open(sidecar).unwrap();
            file.set_len(MAX_DOCUMENT_BYTES).unwrap();
        }

        let error = wiki.documents().unwrap_err();
        assert!(matches!(error, Error::WikiTooLarge { .. }));
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn exclusive_lock_blocks_another_writer() {
        use std::sync::mpsc;
        use std::thread;
        use std::time::Duration;

        let wiki = wiki();
        let lock = wiki.lock_exclusive().unwrap();
        let root = wiki.root().to_path_buf();
        let (sender, receiver) = mpsc::channel();
        let handle = thread::spawn(move || {
            let other = Wiki::new(root);
            let _lock = other.lock_exclusive().unwrap();
            sender.send(()).unwrap();
        });
        assert!(receiver.recv_timeout(Duration::from_millis(100)).is_err());
        drop(lock);
        receiver.recv_timeout(Duration::from_secs(2)).unwrap();
        handle.join().unwrap();
        fs::remove_dir_all(wiki.root()).unwrap();
    }

    #[test]
    fn slugs_are_stable_and_safe() {
        assert_eq!(slugify("  Rust / Error Handling  "), "rust-error-handling");
        assert_eq!(slugify("../../secret"), "secret");
    }
}
