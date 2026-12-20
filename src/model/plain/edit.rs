use super::{
    broken_links, load_locked, read_regular_file, Document, Error, Result, ValidationError,
};
use crate::model::{sync_directory, MAX_WIKI_BYTES};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::Path;
use uuid::Uuid;

pub fn editable<'a>(documents: &'a [Document], target: &str) -> Result<&'a Document> {
    let name = target.strip_prefix("./").unwrap_or(target);
    if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\', '#']) {
        return Err(Error::PlainEditTarget);
    }
    let slug = name.strip_suffix(".md").unwrap_or(name);
    let mut matches = documents.iter().filter(|doc| {
        doc.metadata.slug == slug && doc.path.file_stem().and_then(|s| s.to_str()) == Some(slug)
    });
    let doc = matches
        .next()
        .ok_or_else(|| Error::UnknownSlug { slug: slug.into() })?;
    if matches.next().is_some() {
        return Err(Error::AmbiguousSlug { slug: slug.into() });
    }
    Ok(doc)
}

pub fn edit(
    root: &Path,
    original: &Document,
    editor: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    let directory = File::open(root).map_err(Error::io("open", root))?;
    let folder = std::env::temp_dir().join(format!("lore-edit-{}", Uuid::new_v4()));
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(&folder)
        .map_err(Error::io("create", &folder))?;
    let draft = folder.join(
        original
            .path
            .file_name()
            .expect("indexed Markdown filename"),
    );
    let result = (|| {
        fs::write(&draft, &original.content).map_err(Error::io("write", &draft))?;
        editor(&draft)?;
        let content = read_regular_file(&draft)?;
        if content == original.content {
            return Ok(());
        }
        if content.trim().is_empty() {
            return Err(Error::EmptyEdit);
        }

        // Serialize Lore saves without holding the lock during the editor session.
        directory.lock().map_err(Error::io("lock", root))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let before = directory.metadata().map_err(Error::io("inspect", root))?;
            let now = fs::symlink_metadata(root).map_err(Error::io("inspect", root))?;
            if (before.dev(), before.ino()) != (now.dev(), now.ino()) {
                return Err(Error::EditConflict { path: root.into() });
            }
        }
        save(root, original, content)
    })();
    if let Err(source) = result {
        if fs::symlink_metadata(&draft).is_ok_and(|m| m.is_file())
            && !read_regular_file(&draft).is_ok_and(|text| text == original.content)
        {
            return Err(Error::DraftPreserved {
                source: Box::new(source),
                path: draft,
            });
        }
        let _ = fs::remove_dir_all(folder);
        return Err(source);
    }
    fs::remove_dir_all(&folder).map_err(Error::io("remove draft", &folder))
}

fn save(root: &Path, original: &Document, content: String) -> Result<()> {
    let (mut documents, errors) = load_locked(root)?;
    if !errors.is_empty() {
        return Err(Error::Invalid(errors));
    }
    let path = &original.path;
    let previous = broken_links(&documents);
    let selected = documents
        .iter()
        .position(|doc| doc.path == *path && doc.content == original.content)
        .ok_or_else(|| Error::EditConflict { path: path.clone() })?;
    documents[selected].content = content;
    if documents
        .iter()
        .map(|doc| doc.content.len() as u64)
        .sum::<u64>()
        > MAX_WIKI_BYTES
    {
        return Err(Error::WikiTooLarge {
            limit_mib: MAX_WIKI_BYTES / 1024 / 1024,
        });
    }
    // An anchor removed here can break a citation in a different document.
    let broken: Vec<_> = broken_links(&documents)
        .into_iter()
        .filter(|link| !previous.contains(link))
        .map(|(path, target)| ValidationError::MarkdownLink { path, target })
        .collect();
    if !broken.is_empty() {
        return Err(Error::Invalid(broken));
    }
    replace(root, original, &documents[selected].content)
}

fn replace(root: &Path, original: &Document, content: &str) -> Result<()> {
    let path = &original.path;
    let temporary = root.join(format!(".lore-save-{}", Uuid::new_v4()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temporary)
        .map_err(Error::io("create", &temporary))?;
    let result = (|| {
        file.write_all(content.as_bytes())
            .map_err(Error::io("write", &temporary))?;
        let permissions = fs::symlink_metadata(path)
            .map_err(Error::io("inspect", path))?
            .permissions();
        file.set_permissions(permissions)
            .map_err(Error::io("set permissions", &temporary))?;
        file.sync_all().map_err(Error::io("sync", &temporary))?;
        if read_regular_file(path)? != original.content {
            return Err(Error::EditConflict { path: path.clone() });
        }
        fs::rename(&temporary, path).map_err(Error::io("replace", path))
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result?;
    // Rename has committed the edit. A directory sync failure is a durability warning.
    if let Err(error) = sync_directory(root) {
        crate::print_stderr_line(&format!("warning: saved {}, but {error}", path.display()));
    }
    Ok(())
}
