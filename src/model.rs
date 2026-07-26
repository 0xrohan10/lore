use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

const MAX_TITLE_CHARS: usize = 200;
const MAX_SUMMARY_CHARS: usize = 500;
const MAX_TAGS: usize = 32;
const MAX_TAG_CHARS: usize = 64;
const MAX_IDENTIFIER_CHARS: usize = 80;
const MAX_DOCUMENT_BYTES: u64 = 2 * 1024 * 1024;
const MAX_WIKI_BYTES: u64 = 64 * 1024 * 1024;
const MARKER_NAME: &str = ".lore.toml";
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
    Principle,
    Recipe,
}

impl Kind {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "principle" | "principles" => Ok(Self::Principle),
            "recipe" | "recipes" => Ok(Self::Recipe),
            _ => Err("kind must be `principle` or `recipe`".into()),
        }
    }

    pub fn directory(self) -> &'static str {
        match self {
            Self::Principle => "principles",
            Self::Recipe => "recipes",
        }
    }
}

impl std::fmt::Display for Kind {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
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

impl Format {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "md" | "markdown" => Ok(Self::Markdown),
            "txt" | "text" => Ok(Self::Text),
            "html" | "htm" => Ok(Self::Html),
            _ => Err("format must be `md`, `txt`, or `html`".into()),
        }
    }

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
            serde_yaml::to_string(&metadata).expect("serializing document metadata cannot fail");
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

pub struct WikiLock {
    file: File,
}

impl Drop for WikiLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.file);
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

    pub fn initialize(&self) -> Result<(), String> {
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
        self.validate().map_err(|errors| errors.join("\n"))?;
        if marker.exists() {
            return Ok(());
        }
        let content = toml::to_string_pretty(&Marker {
            version: MARKER_VERSION,
        })
        .map_err(error)?;
        write_artifacts(&[(&marker, content.as_bytes())])
    }

    pub fn open(&self) -> Result<(), String> {
        ensure_existing_directory(&self.root)?;
        ensure_existing_directory(&self.root.join("principles"))?;
        ensure_existing_directory(&self.root.join("recipes"))?;
        validate_marker(&self.root.join(MARKER_NAME))?;
        let _lock = self.lock(true)?;
        recover_interrupted_writes(&self.root, &self.root, true)
    }

    pub fn lock_shared(&self) -> Result<WikiLock, String> {
        self.lock(false)
    }

    pub fn lock_exclusive(&self) -> Result<WikiLock, String> {
        self.lock(true)
    }

    fn lock(&self, exclusive: bool) -> Result<WikiLock, String> {
        let path = self.root.join(LOCK_NAME);
        if fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            return Err(format!("wiki lock cannot be a symlink: {}", path.display()));
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|err| format!("could not open wiki lock {}: {err}", path.display()))?;
        if exclusive {
            file.lock_exclusive()
        } else {
            file.lock_shared()
        }
        .map_err(|err| format!("could not lock wiki {}: {err}", self.root.display()))?;
        Ok(WikiLock { file })
    }

    pub fn documents(&self) -> Result<Vec<Document>, String> {
        let mut paths = Vec::new();
        collect_documents(&self.root, &mut paths)?;
        let total_bytes = paths.iter().try_fold(0_u64, |total, path| {
            let primary_bytes = fs::symlink_metadata(path)
                .map_err(|err| format!("could not inspect {}: {err}", path.display()))?
                .len();
            let sidecar_bytes = match Format::from_path(path) {
                Some(Format::Text | Format::Html) => {
                    let sidecar = sidecar_path(path);
                    fs::symlink_metadata(&sidecar)
                        .map_err(|err| format!("could not inspect {}: {err}", sidecar.display()))?
                        .len()
                }
                _ => 0,
            };
            total
                .checked_add(primary_bytes)
                .and_then(|value| value.checked_add(sidecar_bytes))
                .ok_or_else(|| "wiki size overflowed".to_owned())
        })?;
        if total_bytes > MAX_WIKI_BYTES {
            return Err(format!(
                "wiki documents exceed the {} MiB indexing limit",
                MAX_WIKI_BYTES / 1024 / 1024
            ));
        }
        let mut documents = paths
            .into_iter()
            .map(|path| self.read_document(path))
            .collect::<Result<Vec<_>, _>>()?;
        documents.sort_by(|left, right| {
            left.metadata
                .title
                .cmp(&right.metadata.title)
                .then_with(|| left.metadata.slug.cmp(&right.metadata.slug))
                .then_with(|| left.path.cmp(&right.path))
        });
        Ok(documents)
    }

    pub fn read_document(&self, path: PathBuf) -> Result<Document, String> {
        let format = Format::from_path(&path)
            .ok_or_else(|| format!("unsupported document: {}", path.display()))?;
        let raw = read_regular_file(&path)?;
        let (metadata, content) = if format == Format::Markdown {
            parse_markdown(&path, &raw)?
        } else {
            let metadata_path = sidecar_path(&path);
            let metadata_raw = read_regular_file(&metadata_path)?;
            let metadata = toml::from_str(&metadata_raw)
                .map_err(|err| format!("invalid metadata {}: {err}", metadata_path.display()))?;
            (metadata, raw)
        };
        Ok(Document {
            metadata,
            path,
            content,
            format,
        })
    }

    pub fn find(&self, slug: &str) -> Result<Document, String> {
        self.valid_documents()?
            .into_iter()
            .find(|document| document.metadata.slug == slug)
            .ok_or_else(|| format!("no document has slug `{slug}`"))
    }

    pub fn create_template(
        &self,
        title: &str,
        kind: Kind,
        domain: &str,
        format: Format,
    ) -> Result<Document, String> {
        let domain = slugify(domain);
        let slug = slugify(title);
        if title.trim().chars().count() > MAX_TITLE_CHARS {
            return Err(format!("title cannot exceed {MAX_TITLE_CHARS} characters"));
        }
        if title.chars().any(char::is_control) {
            return Err("title cannot contain control characters".into());
        }
        if domain.is_empty() {
            return Err("domain must contain a letter or number".into());
        }
        if slug.is_empty() {
            return Err("title must contain a letter or number".into());
        }
        if domain.chars().count() > MAX_IDENTIFIER_CHARS {
            return Err(format!(
                "domain cannot exceed {MAX_IDENTIFIER_CHARS} characters"
            ));
        }
        if slug.chars().count() > MAX_IDENTIFIER_CHARS {
            return Err(format!(
                "slug cannot exceed {MAX_IDENTIFIER_CHARS} characters"
            ));
        }
        if self
            .documents()?
            .iter()
            .any(|document| document.metadata.slug == slug)
        {
            return Err(format!("a document with slug `{slug}` already exists"));
        }

        let kind_directory = self.root.join(kind.directory());
        ensure_directory(&kind_directory)?;
        let directory = kind_directory.join(&domain);
        ensure_directory(&directory)?;
        ensure_within(&self.root, &directory)?;
        let path = directory.join(format!("{slug}.{}", format.extension()));
        if path.exists() {
            return Err(format!("{} already exists", path.display()));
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

    pub fn validate(&self) -> Result<Vec<Document>, Vec<String>> {
        let documents = self.documents().map_err(|message| vec![message])?;
        let mut errors = Vec::new();
        let mut slugs: HashMap<&str, &Path> = HashMap::new();

        for document in &documents {
            validate_metadata(document, &self.root, &mut errors);
            if let Some(previous) = slugs.insert(&document.metadata.slug, &document.path) {
                errors.push(format!(
                    "duplicate slug `{}` in {} and {}",
                    document.metadata.slug,
                    previous.display(),
                    document.path.display()
                ));
            }
        }

        let known: HashSet<_> = documents
            .iter()
            .map(|document| document.metadata.slug.as_str())
            .collect();
        for document in &documents {
            for link in document.links() {
                if !known.contains(link.as_str()) {
                    errors.push(format!(
                        "{} links to unknown slug `[[{}]]`",
                        document.path.display(),
                        link
                    ));
                }
            }
        }

        if errors.is_empty() {
            Ok(documents)
        } else {
            Err(errors)
        }
    }

    pub fn remove(&self, slug: &str) -> Result<PathBuf, String> {
        let documents = self.valid_documents()?;
        let document = documents
            .iter()
            .find(|document| document.metadata.slug == slug)
            .ok_or_else(|| format!("no document has slug `{slug}`"))?;
        let backlinks: Vec<_> = documents
            .iter()
            .filter(|candidate| candidate.metadata.slug != slug)
            .filter(|candidate| candidate.links().iter().any(|link| link == slug))
            .map(|candidate| candidate.metadata.slug.as_str())
            .collect();
        if !backlinks.is_empty() {
            return Err(format!(
                "cannot remove `{slug}`; linked from {}",
                backlinks.join(", ")
            ));
        }
        let path = document.path.clone();
        self.discard(document)?;
        Ok(path)
    }

    pub fn commit(&self, document: &Document) -> Result<Option<String>, String> {
        let pending = document.pending_path();
        let record = read_transaction_record(&pending)?;
        validate_transaction_record(&pending, &record)?;
        sync_transaction_artifacts(
            document
                .path
                .parent()
                .ok_or_else(|| format!("{} has no parent directory", document.path.display()))?,
            &record,
        )?;
        let content = toml::to_string_pretty(&record).map_err(error)?;
        let committed = document.committed_path();
        write_artifacts(&[(&committed, content.as_bytes())])?;
        fs::remove_file(&pending)
            .map_err(|err| format!("could not commit {}: {err}", document.path.display()))?;
        let parent = document
            .path
            .parent()
            .ok_or_else(|| format!("{} has no parent directory", document.path.display()))?;
        if let Err(err) = sync_directory(parent) {
            return Ok(Some(format!(
                "document was committed, but pending-marker cleanup was not durably synced: {err}"
            )));
        }
        fs::remove_file(&committed)
            .map_err(|err| format!("could not clean up {}: {err}", committed.display()))?;
        Ok(sync_directory(parent).err().map(|err| {
            format!(
                "document was committed, but commit-marker cleanup was not durably synced: {err}"
            )
        }))
    }

    pub fn discard(&self, document: &Document) -> Result<(), String> {
        let parent = document
            .path
            .parent()
            .ok_or_else(|| format!("{} has no parent directory", document.path.display()))?;
        let staging = create_staging_directory(parent, &document.metadata.slug)?;
        let staged_document = staging.join(
            document
                .path
                .file_name()
                .ok_or_else(|| format!("{} has no file name", document.path.display()))?,
        );
        fs::rename(&document.path, &staged_document).map_err(error)?;
        if let Some(sidecar) = document.sidecar_path() {
            let staged_sidecar = staging.join(
                sidecar
                    .file_name()
                    .ok_or_else(|| format!("{} has no file name", sidecar.display()))?,
            );
            if let Err(sidecar_error) = fs::rename(&sidecar, staged_sidecar) {
                let rollback = fs::rename(&staged_document, &document.path);
                let _ = fs::remove_dir(&staging);
                return match rollback {
                    Ok(()) => Err(format!("could not stage {}: {sidecar_error}", sidecar.display())),
                    Err(rollback_error) => Err(format!(
                        "could not stage {}: {sidecar_error}; document recovery is in {}: {rollback_error}",
                        sidecar.display(),
                        staging.display()
                    )),
                };
            }
        }
        let pending = document.pending_path();
        if pending.exists() {
            let staged_pending = staging.join(
                pending
                    .file_name()
                    .ok_or_else(|| format!("{} has no file name", pending.display()))?,
            );
            fs::rename(&pending, staged_pending)
                .map_err(|err| format!("could not stage {}: {err}", pending.display()))?;
        }
        fs::remove_dir_all(&staging).map_err(|err| {
            format!(
                "document was removed from the wiki but cleanup failed; recoverable files remain in {}: {err}",
                staging.display()
            )
        })
    }

    pub fn quarantine(&self, document: &Document) -> Result<PathBuf, String> {
        let drafts = self.root.join(".lore-drafts");
        ensure_directory(&drafts)?;
        let staging = create_staging_directory(&drafts, &document.metadata.slug)?;
        let mut staged_document = None;
        if fs::symlink_metadata(&document.path).is_ok() {
            let staged = staging.join(
                document
                    .path
                    .file_name()
                    .ok_or_else(|| format!("{} has no file name", document.path.display()))?,
            );
            fs::rename(&document.path, &staged).map_err(error)?;
            staged_document = Some(staged);
        }
        let mut staged_sidecar = false;
        if let Some(sidecar) = document.sidecar_path() {
            if fs::symlink_metadata(&sidecar).is_ok() {
                let staged = staging.join(
                    sidecar
                        .file_name()
                        .ok_or_else(|| format!("{} has no file name", sidecar.display()))?,
                );
                if let Err(sidecar_error) = fs::rename(&sidecar, staged) {
                    let rollback = staged_document
                        .as_ref()
                        .map(|path| fs::rename(path, &document.path))
                        .transpose();
                    let _ = fs::remove_dir(&staging);
                    return match rollback {
                        Ok(_) => Err(format!(
                            "could not quarantine {}: {sidecar_error}",
                            sidecar.display()
                        )),
                        Err(rollback_error) => Err(format!(
                            "could not quarantine {}: {sidecar_error}; document recovery is in {}: {rollback_error}",
                            sidecar.display(),
                            staging.display()
                        )),
                    };
                }
                staged_sidecar = true;
            }
        }
        let pending = document.pending_path();
        if pending.exists() {
            let staged = staging.join(
                pending
                    .file_name()
                    .ok_or_else(|| format!("{} has no file name", pending.display()))?,
            );
            fs::rename(&pending, staged)
                .map_err(|err| format!("could not quarantine {}: {err}", pending.display()))?;
            staged_sidecar = true;
        }
        if staged_document.is_none() && !staged_sidecar {
            let _ = fs::remove_dir(&staging);
            return Err("no draft artifacts remain to preserve".into());
        }
        Ok(staging)
    }

    pub fn has_artifacts(&self, document: &Document) -> bool {
        fs::symlink_metadata(&document.path).is_ok()
            || fs::symlink_metadata(document.pending_path()).is_ok()
            || document
                .sidecar_path()
                .is_some_and(|path| fs::symlink_metadata(path).is_ok())
    }

    fn valid_documents(&self) -> Result<Vec<Document>, String> {
        self.validate().map_err(|errors| errors.join("\n"))
    }
}

fn collect_documents(directory: &Path, output: &mut Vec<PathBuf>) -> Result<(), String> {
    if !directory.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(directory).map_err(error)? {
        let entry = entry.map_err(error)?;
        let path = entry.path();
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let file_type = entry
            .file_type()
            .map_err(|err| format!("could not inspect {}: {err}", path.display()))?;
        if file_type.is_symlink() {
            return Err(format!(
                "symlinks are not allowed inside the wiki: {}",
                path.display()
            ));
        }
        if file_type.is_dir() {
            collect_documents(&path, output)?;
        } else if file_type.is_file() && Format::from_path(&path).is_some() {
            output.push(path);
        }
    }
    Ok(())
}

fn parse_markdown(path: &Path, raw: &str) -> Result<(Metadata, String), String> {
    let rest = raw.strip_prefix("---\n").ok_or_else(|| {
        format!(
            "{} must begin with YAML frontmatter delimited by `---`",
            path.display()
        )
    })?;
    let (frontmatter, body) = rest
        .split_once("\n---\n")
        .ok_or_else(|| format!("{} has unterminated YAML frontmatter", path.display()))?;
    let metadata = serde_yaml::from_str(frontmatter)
        .map_err(|err| format!("invalid frontmatter {}: {err}", path.display()))?;
    Ok((metadata, body.to_owned()))
}

fn write_template(path: &Path, format: Format, metadata: &Metadata) -> Result<String, String> {
    let content = match format {
        Format::Markdown => {
            let frontmatter = serde_yaml::to_string(metadata).map_err(error)?;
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
        Some(toml::to_string_pretty(metadata).map_err(error)?)
    };
    let transaction = transaction_record(path, format)?;
    let pending_content = toml::to_string_pretty(&transaction).map_err(error)?;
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

fn validate_metadata(document: &Document, root: &Path, errors: &mut Vec<String>) {
    let metadata = &document.metadata;
    for (field, value, max_chars) in [
        ("title", metadata.title.as_str(), MAX_TITLE_CHARS),
        ("summary", metadata.summary.as_str(), MAX_SUMMARY_CHARS),
        ("domain", metadata.domain.as_str(), MAX_IDENTIFIER_CHARS),
        ("slug", metadata.slug.as_str(), MAX_IDENTIFIER_CHARS),
    ] {
        if value.trim().is_empty() {
            errors.push(format!(
                "{} has an empty `{field}`",
                document.path.display()
            ));
        }
        if value.chars().count() > max_chars {
            errors.push(format!(
                "{} has `{field}` longer than {max_chars} characters",
                document.path.display()
            ));
        }
        if value.chars().any(char::is_control) {
            errors.push(format!(
                "{} has control characters in `{field}`",
                document.path.display()
            ));
        }
    }
    if metadata.tags.len() > MAX_TAGS {
        errors.push(format!(
            "{} has more than {MAX_TAGS} tags",
            document.path.display()
        ));
    }
    for tag in &metadata.tags {
        if tag.trim().is_empty() {
            errors.push(format!("{} has an empty tag", document.path.display()));
        }
        if tag.chars().count() > MAX_TAG_CHARS {
            errors.push(format!(
                "{} has a tag longer than {MAX_TAG_CHARS} characters",
                document.path.display()
            ));
        }
        if tag.chars().any(char::is_control) {
            errors.push(format!(
                "{} has control characters in a tag",
                document.path.display()
            ));
        }
    }
    if slugify(&metadata.slug) != metadata.slug {
        errors.push(format!(
            "{} has invalid slug `{}`; use lowercase words separated by hyphens",
            document.path.display(),
            metadata.slug
        ));
    }
    if slugify(&metadata.domain) != metadata.domain {
        errors.push(format!(
            "{} has invalid domain `{}`; use lowercase words separated by hyphens",
            document.path.display(),
            metadata.domain
        ));
    }
    let expected = root
        .join(metadata.kind.directory())
        .join(&metadata.domain)
        .join(format!("{}.{}", metadata.slug, document.format.extension()));
    if document.path != expected {
        errors.push(format!(
            "{} does not match its metadata; expected {}",
            document.path.display(),
            expected.display()
        ));
    }
}

fn ensure_directory(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Err(format!("directory cannot be a symlink: {}", path.display()))
        }
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(format!("path is not a directory: {}", path.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
            ensure_directory(parent)?;
            match fs::create_dir(path) {
                Ok(()) => sync_directory(parent),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    ensure_directory(path)
                }
                Err(err) => Err(format!("could not create {}: {err}", path.display())),
            }
        }
        Err(err) => Err(format!("could not inspect {}: {err}", path.display())),
    }
}

fn ensure_existing_directory(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(format!(
            "wiki directory cannot be a symlink: {}",
            path.display()
        )),
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(format!("wiki path is not a directory: {}", path.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(format!(
            "wiki is not initialized at {}; run `lore init {}`",
            path.display(),
            path.display()
        )),
        Err(err) => Err(format!("could not inspect {}: {err}", path.display())),
    }
}

fn validate_marker(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!(
                "wiki marker is missing at {}; run `lore init`",
                path.display()
            ));
        }
        Err(err) => {
            return Err(format!(
                "could not inspect wiki marker {}; repair its permissions: {err}",
                path.display()
            ));
        }
        Ok(_) => {}
    }
    let repair = format!("move {} aside, then run `lore init`", path.display());
    let raw = read_regular_file(path).map_err(|err| {
        format!(
            "could not read wiki marker {}: {err}; {repair}",
            path.display()
        )
    })?;
    let marker: Marker = toml::from_str(&raw)
        .map_err(|err| format!("malformed wiki marker {}: {err}; {repair}", path.display()))?;
    if marker.version == MARKER_VERSION {
        Ok(())
    } else {
        Err(format!(
            "unsupported wiki marker version {} in {}; install a compatible lore version",
            marker.version,
            path.display()
        ))
    }
}

fn recover_interrupted_writes(
    root: &Path,
    directory: &Path,
    cleanup_artifacts: bool,
) -> Result<(), String> {
    let committed: Vec<_> = fs::read_dir(directory)
        .map_err(error)?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            transaction_slug(&name, COMMITTED_SUFFIX).map(|slug| (entry.path(), slug.to_owned()))
        })
        .collect();
    for (marker, slug) in committed {
        recover_committed_document(directory, &marker, &slug)?;
    }

    let pending: Vec<_> = fs::read_dir(directory)
        .map_err(error)?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            transaction_slug(&name, PENDING_SUFFIX).map(|slug| (entry.path(), slug.to_owned()))
        })
        .collect();
    for (marker, slug) in pending {
        recover_pending_document(root, directory, &marker, &slug)?;
    }

    for entry in fs::read_dir(directory).map_err(error)? {
        let entry = entry.map_err(error)?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let file_type = entry
            .file_type()
            .map_err(|err| format!("could not inspect {}: {err}", path.display()))?;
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
            fs::remove_file(&path)
                .map_err(|err| format!("could not remove {}: {err}", path.display()))?;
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
                fs::remove_file(&path)
                    .map_err(|err| format!("could not remove {}: {err}", path.display()))?;
            }
            continue;
        }
        if matches!(Format::from_path(&path), Some(Format::Text | Format::Html))
            && !sidecar_path(&path).is_file()
        {
            let drafts = root.join(".lore-drafts");
            ensure_directory(&drafts)?;
            let slug = path
                .file_stem()
                .map(|value| value.to_string_lossy())
                .unwrap_or_default();
            let staging = create_staging_directory(&drafts, &slug)?;
            let recovered = staging.join(
                path.file_name()
                    .ok_or_else(|| format!("{} has no file name", path.display()))?,
            );
            fs::rename(&path, &recovered)
                .map_err(|err| format!("could not recover {}: {err}", path.display()))?;
            sync_directory(directory)?;
            sync_directory(&staging)?;
        }
    }
    Ok(())
}

fn transaction_slug<'a>(name: &'a str, suffix: &str) -> Option<&'a str> {
    name.strip_prefix('.')?.strip_suffix(suffix)
}

fn recover_committed_document(directory: &Path, marker: &Path, slug: &str) -> Result<(), String> {
    let record = read_transaction_record(marker)?;
    if transaction_slug(
        &marker
            .file_name()
            .map(|value| value.to_string_lossy())
            .unwrap_or_default(),
        COMMITTED_SUFFIX,
    ) != Some(slug)
    {
        return Err(format!(
            "commit marker slug mismatch in {}",
            marker.display()
        ));
    }
    sync_transaction_artifacts(directory, &record)?;
    let pending = directory.join(format!(".{slug}{PENDING_SUFFIX}"));
    if pending.exists() {
        fs::remove_file(&pending)
            .map_err(|err| format!("could not remove {}: {err}", pending.display()))?;
        sync_directory(directory)?;
    }
    fs::remove_file(marker)
        .map_err(|err| format!("could not remove {}: {err}", marker.display()))?;
    sync_directory(directory)
}

fn recover_pending_document(
    root: &Path,
    directory: &Path,
    marker: &Path,
    slug: &str,
) -> Result<(), String> {
    let record = read_transaction_record(marker)?;
    if transaction_slug(
        &marker
            .file_name()
            .map(|value| value.to_string_lossy())
            .unwrap_or_default(),
        PENDING_SUFFIX,
    ) != Some(slug)
    {
        return Err(format!(
            "pending marker slug mismatch in {}",
            marker.display()
        ));
    }
    let drafts = root.join(".lore-drafts");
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
    let recovered_marker = staging.join(
        marker
            .file_name()
            .ok_or_else(|| format!("{} has no file name", marker.display()))?,
    );
    move_or_resume(marker, &recovered_marker)?;
    sync_directory(directory)?;
    sync_directory(&staging)
}

fn move_or_resume(source: &Path, destination: &Path) -> Result<(), String> {
    match (
        fs::symlink_metadata(source).is_ok(),
        fs::symlink_metadata(destination).is_ok(),
    ) {
        (true, false) => fs::rename(source, destination)
            .map_err(|err| format!("could not recover {}: {err}", source.display())),
        (false, true) | (false, false) => Ok(()),
        (true, true) => Err(format!(
            "recovery found both {} and {}",
            source.display(),
            destination.display()
        )),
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

fn read_regular_file(path: &Path) -> Result<String, String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|err| format!("could not inspect {}: {err}", path.display()))?;
    if metadata.file_type().is_symlink() {
        return Err(format!(
            "symlinks are not allowed inside the wiki: {}",
            path.display()
        ));
    }
    if !metadata.is_file() {
        return Err(format!("path is not a regular file: {}", path.display()));
    }
    if metadata.len() > MAX_DOCUMENT_BYTES {
        return Err(format!(
            "{} exceeds the {} MiB document limit",
            path.display(),
            MAX_DOCUMENT_BYTES / 1024 / 1024
        ));
    }
    fs::read_to_string(path).map_err(|err| format!("could not read {}: {err}", path.display()))
}

fn ensure_within(root: &Path, path: &Path) -> Result<(), String> {
    let canonical_root = fs::canonicalize(root).map_err(error)?;
    let canonical_path = fs::canonicalize(path).map_err(error)?;
    if canonical_path.starts_with(&canonical_root) {
        Ok(())
    } else {
        Err(format!(
            "path escapes wiki root: {}",
            canonical_path.display()
        ))
    }
}

fn write_artifacts(artifacts: &[(&Path, &[u8])]) -> Result<(), String> {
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
            return Err(format!("{} already exists", target.display()));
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
            return Err(format!("could not publish {}: {err}", target.display()));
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
            return if rollback_errors.is_empty() {
                Err(format!(
                    "could not durably publish documents in {}: {sync_error}; publication was rolled back",
                    parent.display()
                ))
            } else {
                Err(format!(
                    "could not durably publish documents in {}: {sync_error}; rollback was incomplete: {}",
                    parent.display(),
                    rollback_errors.join("; ")
                ))
            };
        }
    }
    Ok(())
}

fn sync_directory(path: &Path) -> Result<(), String> {
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|err| format!("could not sync directory {}: {err}", path.display()))
}

fn write_temporary_file(target: &Path, content: &[u8]) -> Result<PathBuf, String> {
    let parent = target
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", target.display()))?;
    let name = target
        .file_name()
        .ok_or_else(|| format!("{} has no file name", target.display()))?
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
            Err(err) => {
                return Err(format!(
                    "could not create temporary file {}: {err}",
                    temporary.display()
                ));
            }
        };
        if let Err(err) = file.write_all(content) {
            drop(file);
            let _ = fs::remove_file(&temporary);
            return Err(format!(
                "could not write temporary file {}: {err}",
                temporary.display()
            ));
        }
        if let Err(err) = file.sync_all() {
            drop(file);
            let _ = fs::remove_file(&temporary);
            return Err(format!(
                "could not sync temporary file {}: {err}",
                temporary.display()
            ));
        }
        return Ok(temporary);
    }
    Err(format!(
        "could not allocate a temporary file for {}",
        target.display()
    ))
}

fn create_staging_directory(parent: &Path, slug: &str) -> Result<PathBuf, String> {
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
            Err(err) => return Err(format!("could not create {}: {err}", path.display())),
        }
    }
    Err(format!(
        "could not allocate a deletion staging directory in {}",
        parent.display()
    ))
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

fn transaction_record(path: &Path, format: Format) -> Result<TransactionRecord, String> {
    let primary = path
        .file_name()
        .ok_or_else(|| format!("{} has no file name", path.display()))?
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

fn read_transaction_record(path: &Path) -> Result<TransactionRecord, String> {
    let raw = read_regular_file(path)?;
    let record: TransactionRecord = toml::from_str(&raw)
        .map_err(|err| format!("invalid transaction marker {}: {err}", path.display()))?;
    validate_transaction_record(path, &record)?;
    Ok(record)
}

fn validate_transaction_record(path: &Path, record: &TransactionRecord) -> Result<(), String> {
    if record.version != TRANSACTION_VERSION {
        return Err(format!(
            "unsupported transaction marker version {} in {}",
            record.version,
            path.display()
        ));
    }
    let valid_id = record.id.len() == 32 && record.id.bytes().all(|byte| byte.is_ascii_hexdigit());
    if !valid_id {
        return Err(format!("invalid transaction id in {}", path.display()));
    }
    let primary = Path::new(&record.primary);
    if primary.file_name() != Some(primary.as_os_str()) || Format::from_path(primary).is_none() {
        return Err(format!("invalid primary path in {}", path.display()));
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
        return Err(format!("transaction slug mismatch in {}", path.display()));
    }
    let expected_sidecar = match Format::from_path(primary) {
        Some(Format::Text | Format::Html) => Some(format!(".{slug}.lore.toml")),
        Some(Format::Markdown) => None,
        None => unreachable!(),
    };
    if record.sidecar != expected_sidecar {
        return Err(format!(
            "transaction sidecar mismatch in {}",
            path.display()
        ));
    }
    Ok(())
}

fn sync_transaction_artifacts(directory: &Path, record: &TransactionRecord) -> Result<(), String> {
    sync_regular_file(&directory.join(&record.primary))?;
    if let Some(sidecar) = &record.sidecar {
        sync_regular_file(&directory.join(sidecar))?;
    }
    Ok(())
}

fn sync_regular_file(path: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|err| format!("could not inspect {}: {err}", path.display()))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(format!("path is not a regular file: {}", path.display()));
    }
    File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(|err| format!("could not sync {}: {err}", path.display()))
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

fn error(error: impl std::fmt::Display) -> String {
    error.to_string()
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
        assert!(errors
            .iter()
            .any(|message| message.contains("unknown slug")));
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
        assert!(error.contains("module-recipe"));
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

        let error = wiki.find("first").unwrap_err();
        assert!(error.contains("duplicate slug `first`"));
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
        assert!(errors
            .iter()
            .any(|message| message.contains("control characters in `title`")));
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
        assert!(error.contains("symlink"));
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
        assert!(error.contains("not initialized"));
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
        assert!(error.contains("move"));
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
        assert!(error.contains("document limit"));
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
        assert!(error.contains("indexing limit"));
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
