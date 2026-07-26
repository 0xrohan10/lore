use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TEMPORARY_FILE: AtomicU64 = AtomicU64::new(0);

#[derive(Deserialize, Serialize)]
struct Config {
    docs: PathBuf,
}

pub struct SavedConfig {
    pub path: PathBuf,
    pub durability_warning: Option<String>,
}

pub fn resolve_root() -> Result<PathBuf> {
    if let Some(path) = env::var_os("LORE_PATH") {
        return absolute(&checked_environment_path("LORE_PATH", &path)?);
    }
    if let Some(path) = load(&config_path()?)? {
        if !path.is_absolute() {
            return Err(Error::RelativeConfiguredPath { path });
        }
        return Ok(path);
    }
    Ok(home_directory()?.join("Docs"))
}

pub fn normalize_input(value: &str) -> Result<PathBuf> {
    if value.is_empty() {
        return Err(Error::EmptyDocsPath);
    }
    let expanded = if value == "~" {
        home_directory()?
    } else if let Some(rest) = value.strip_prefix("~/") {
        home_directory()?.join(rest)
    } else if value.starts_with('~') {
        return Err(Error::UnsupportedHomePath);
    } else {
        PathBuf::from(value)
    };
    absolute(&expanded)
}

pub fn save_root(root: &Path) -> Result<SavedConfig> {
    if !root.is_absolute() {
        return Err(Error::RelativeDocsPath {
            path: root.to_path_buf(),
        });
    }
    let path = config_path()?;
    let durability_warning = save(&path, root)?;

    Ok(SavedConfig {
        path,
        durability_warning,
    })
}

fn config_path() -> Result<PathBuf> {
    if let Some(path) = env::var_os("LORE_CONFIG") {
        return checked_environment_path("LORE_CONFIG", &path);
    }
    if let Some(path) = env::var_os("XDG_CONFIG_HOME") {
        if !path.is_empty() {
            return Ok(PathBuf::from(path).join("lore/config.toml"));
        }
    }
    Ok(home_directory()?.join(".config/lore/config.toml"))
}

fn checked_environment_path(name: &'static str, value: &std::ffi::OsStr) -> Result<PathBuf> {
    if value.is_empty() {
        Err(Error::EmptyEnvironmentPath { name })
    } else {
        Ok(PathBuf::from(value))
    }
}

fn home_directory() -> Result<PathBuf> {
    env::var_os("HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .ok_or(Error::HomeUnavailable)
}

fn absolute(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        env::current_dir()
            .map(|directory| directory.join(path))
            .map_err(Error::CurrentDirectory)
    }
}

fn load(path: &Path) -> Result<Option<PathBuf>> {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(Error::io("read", path)(err)),
    };

    let config: Config = toml::from_str(&raw).map_err(|source| Error::InvalidConfig {
        path: path.to_path_buf(),
        source,
    })?;

    Ok(Some(config.docs))
}

fn save(path: &Path, root: &Path) -> Result<Option<String>> {
    let parent = parent_directory(path);
    ensure_config_directory(parent)?;

    let content = toml::to_string_pretty(&Config {
        docs: root.to_path_buf(),
    })?;
    let (temporary, mut file) = create_temporary_file(path)?;

    if let Err(err) = file.write_all(content.as_bytes()) {
        drop(file);
        let _ = fs::remove_file(&temporary);
        return Err(Error::io("write", temporary)(err));
    }
    if let Err(err) = file.sync_all() {
        drop(file);
        let _ = fs::remove_file(&temporary);
        return Err(Error::io("sync", temporary)(err));
    }
    drop(file);

    if let Err(err) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(Error::io("replace", path)(err));
    }

    Ok(sync_directory(parent).err().map(|err| {
        format!(
            "configuration was replaced at {}, but its directory could not be durably synced: {err}",
            path.display()
        )
    }))
}

fn ensure_config_directory(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(Error::ConfigPathNotDirectory {
            path: path.to_path_buf(),
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let parent = parent_directory(path);
            ensure_config_directory(parent)?;
            match fs::create_dir(path) {
                Ok(()) => sync_directory(parent),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    ensure_config_directory(path)
                }
                Err(err) => Err(Error::io("create", path)(err)),
            }
        }
        Err(err) => Err(Error::io("inspect", path)(err)),
    }
}

fn create_temporary_file(path: &Path) -> Result<(PathBuf, File)> {
    let parent = parent_directory(path);
    let name = path
        .file_name()
        .ok_or_else(|| Error::NoFileName {
            path: path.to_path_buf(),
        })?
        .to_string_lossy();

    for _ in 0..100 {
        let sequence = NEXT_TEMPORARY_FILE.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!(
            ".{name}.lore-write-{}-{sequence}",
            std::process::id()
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(file) => return Ok((temporary, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(Error::io("create", temporary)(err)),
        }
    }

    Err(Error::TemporaryConfigExhausted {
        path: parent.to_path_buf(),
    })
}

fn sync_directory(path: &Path) -> Result<()> {
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(Error::io("sync directory", path))
}

fn parent_directory(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    static NEXT_TEST_DIRECTORY: AtomicU64 = AtomicU64::new(0);

    fn temporary_directory() -> PathBuf {
        let unique = NEXT_TEST_DIRECTORY.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("lore-config-{}-{unique}", std::process::id()));
        fs::create_dir(&path).unwrap();
        path
    }

    #[test]
    fn config_round_trips_an_absolute_docs_path() {
        let directory = temporary_directory();
        let config = directory.join("config.toml");
        let docs = directory.join("knowledge");
        save(&config, &docs).unwrap();
        assert_eq!(load(&config).unwrap(), Some(docs));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn saving_again_replaces_the_configured_root() {
        let directory = temporary_directory();
        let config = directory.join("config.toml");
        save(&config, &directory.join("first")).unwrap();
        let second = directory.join("second");
        save(&config, &second).unwrap();
        assert_eq!(load(&config).unwrap(), Some(second));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn missing_config_has_no_saved_root() {
        let directory = temporary_directory();
        assert_eq!(load(&directory.join("missing.toml")).unwrap(), None);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn empty_path_overrides_are_rejected() {
        for name in ["LORE_PATH", "LORE_CONFIG"] {
            let error = checked_environment_path(name, std::ffi::OsStr::new("")).unwrap_err();
            assert!(matches!(
                error,
                Error::EmptyEnvironmentPath { name: reported } if reported == name
            ));
            assert_eq!(error.to_string(), format!("{name} cannot be empty"));
        }
    }
}
