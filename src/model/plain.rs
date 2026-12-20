//! Link and edit targets are looked up in memory, never opened as user-supplied paths.
use super::{
    file_stem, read_regular_file, slugify, Document, Format, Kind, Metadata, Wiki, MAX_TITLE_CHARS,
};
use crate::error::{Error, Result, ValidationError};
use std::fs;
use std::path::{Path, PathBuf};

mod edit;
pub use edit::{edit, editable};

pub fn load(root: &Path) -> Result<(Vec<Document>, Vec<ValidationError>)> {
    let metadata = fs::symlink_metadata(root).map_err(Error::io("inspect", root))?;
    if metadata.is_symlink() {
        return Err(Error::WikiDirectorySymlink { path: root.into() });
    }
    if !metadata.is_dir() {
        return Err(Error::WikiPathNotDirectory { path: root.into() });
    }
    let directory = fs::File::open(root).map_err(Error::io("open", root))?;
    directory.lock_shared().map_err(Error::io("lock", root))?;
    load_locked(root)
}

fn load_locked(root: &Path) -> Result<(Vec<Document>, Vec<ValidationError>)> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(root).map_err(Error::io("read", root))? {
        let path = entry.map_err(Error::io("read", root))?.path();
        if path.extension().is_some_and(|ext| ext == "md")
            && path
                .file_name()
                .is_some_and(|name| !name.as_encoded_bytes().starts_with(b"."))
        {
            paths.push(path);
        }
    }
    Wiki::load_paths(paths, read)
}

fn read(path: PathBuf) -> Result<Document> {
    let content = read_regular_file(&path)?;
    let slug = file_stem(&path);
    let title = content
        .lines()
        .find_map(|line| line.trim().strip_prefix("# "))
        .unwrap_or(&slug)
        .chars()
        .take(MAX_TITLE_CHARS)
        .collect();
    Ok(Document {
        path,
        content,
        format: Format::Markdown,
        metadata: Metadata {
            slug,
            title,
            kind: Kind::Plain,
            summary: String::new(),
            tags: Vec::new(),
            domain: String::new(),
        },
    })
}

fn anchor(line: &str) -> Option<&str> {
    let tag = line.trim().strip_prefix("<a ")?;
    let value = tag
        .strip_prefix("id=")
        .or_else(|| tag.strip_prefix("name="))?;
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    value[1..].split_once(quote).map(|(id, _)| id)
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let (marks, title) = line.trim().split_once(' ')?;
    ((1..=6).contains(&marks.len()) && marks.bytes().all(|c| c == b'#'))
        .then_some((marks.len(), title))
}

fn section<'a>(content: &'a str, fragment: &str) -> Option<&'a str> {
    // Prefer an exact citation ID over a heading that happens to slugify to it.
    let lines = content.split_inclusive('\n');
    let explicit = lines
        .clone()
        .position(|line| anchor(line) == Some(fragment));
    let start = explicit.or_else(|| {
        lines
            .clone()
            .position(|line| heading(line).is_some_and(|(_, title)| slugify(title) == fragment))
    })?;
    let from: usize = lines.take(start).map(str::len).sum();
    let mut rest = content[from..].split_inclusive('\n');
    let first = rest.next()?;
    let mut len = first.len();
    let mut depth = heading(first).map(|(level, _)| level);
    let mut before_body = explicit.is_some();
    for line in rest {
        if explicit.is_some() && anchor(line).is_some() {
            break;
        }
        if let Some((level, _)) = heading(line) {
            if before_body {
                depth = Some(level);
            } else if depth.is_none_or(|parent| level <= parent) {
                break;
            }
        }
        before_body &= line.trim().is_empty();
        len += line.len();
    }
    Some(&content[from..from + len])
}

pub fn show<'a>(documents: &'a [Document], target: &str) -> Result<&'a str> {
    let (file, fragment) = target.split_once('#').unwrap_or((target, ""));
    let file = file.strip_prefix("./").unwrap_or(file);
    let slug = file.strip_suffix(".md").unwrap_or(file);
    let doc = documents
        .iter()
        .find(|doc| doc.metadata.slug == slug)
        .ok_or_else(|| Error::UnknownSlug { slug: slug.into() })?;
    if fragment.is_empty() {
        return Ok(&doc.content);
    }
    section(&doc.content, fragment).ok_or_else(|| Error::UnknownAnchor {
        target: target.into(),
    })
}

pub fn check_links(documents: &[Document]) -> Vec<ValidationError> {
    broken_links(documents)
        .into_iter()
        .map(|(path, target)| ValidationError::MarkdownLink { path, target })
        .collect()
}

fn broken_links(documents: &[Document]) -> Vec<(PathBuf, String)> {
    let mut errors = Vec::new();
    for doc in documents {
        for tail in doc.content.split("](").skip(1) {
            let Some((target, _)) = tail.split_once(')') else {
                continue;
            };
            let file = target.split('#').next().unwrap_or_default();
            let valid = if file.is_empty() {
                show(documents, &format!("{}.md{target}", doc.metadata.slug)).is_ok()
            } else if file.ends_with(".md") && !file.contains(':') && !file.starts_with('/') {
                show(documents, target).is_ok()
            } else {
                continue;
            };
            if !valid {
                errors.push((doc.path.clone(), target.into()));
            }
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn citations_round_trip_in_source_order() {
        for newline in ["\n", "\r\n"] {
            for count in 1..=16 {
                let passages: Vec<_> = (0..count)
                    .map(|i| {
                        let title = if i % 2 == 0 { "## Detail\n" } else { "" };
                        format!("<a id=\"ref-{i}\"></a>\n\n{title}> Café {i}\n")
                            .replace('\n', newline)
                    })
                    .collect();
                let content = format!("# Ref 0\n{}", passages.concat());
                for (i, passage) in passages.iter().enumerate() {
                    assert_eq!(
                        section(&content, &format!("ref-{i}")),
                        Some(passage.as_str())
                    );
                }
            }
        }
    }
}
