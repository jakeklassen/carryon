//! Where a vault's bytes live. Nothing is ever changed once written, so the
//! same layout suits a folder and, later, S3.

use std::{fs, io, io::Write, path::PathBuf};

use crate::{Error, Result};

pub trait Store {
    /// The bytes at `key`, or `None` when there are none.
    fn read(&self, key: &str) -> Result<Option<Vec<u8>>>;

    /// Whether there is anything at `key`.
    fn contains(&self, key: &str) -> Result<bool> {
        Ok(self.read(key)?.is_some())
    }

    /// Writes `key` whole or not at all. Returns `false`, changing nothing,
    /// when it already exists.
    fn create(&self, key: &str, bytes: &[u8]) -> Result<bool>;

    /// The names directly inside `prefix`, in no particular order.
    fn list(&self, prefix: &str) -> Result<Vec<String>>;
}

impl<S: Store + ?Sized> Store for &S {
    fn read(&self, key: &str) -> Result<Option<Vec<u8>>> {
        (**self).read(key)
    }

    fn contains(&self, key: &str) -> Result<bool> {
        (**self).contains(key)
    }

    fn create(&self, key: &str, bytes: &[u8]) -> Result<bool> {
        (**self).create(key, bytes)
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        (**self).list(prefix)
    }
}

const TEMP_PREFIX: &str = ".tmp-";

/// A vault in a folder.
#[derive(Debug, Clone)]
pub struct FolderStore {
    root: PathBuf,
}

impl FolderStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn path(&self, key: &str) -> PathBuf {
        self.root.join(key)
    }
}

impl Store for FolderStore {
    fn read(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let path = self.path(key);
        match fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Error::io(path)(e)),
        }
    }

    fn contains(&self, key: &str) -> Result<bool> {
        let path = self.path(key);
        path.try_exists().map_err(Error::io(path))
    }

    fn create(&self, key: &str, bytes: &[u8]) -> Result<bool> {
        let path = self.path(key);
        if path.exists() {
            return Ok(false);
        }
        let folder = path.parent().unwrap_or(&self.root);
        create_private_dir(folder)?;
        let mut temp = tempfile::Builder::new()
            .prefix(TEMP_PREFIX)
            .tempfile_in(folder)
            .map_err(Error::io(folder))?;
        temp.write_all(bytes)
            .and_then(|()| temp.as_file().sync_all())
            .map_err(Error::io(&path))?;
        match temp.persist_noclobber(&path) {
            Ok(_) => {
                sync_dir(folder)?;
                Ok(true)
            }
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(Error::io(path)(e.error)),
        }
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        let path = self.path(prefix);
        let entries = match fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(Error::io(path)(e)),
        };
        let mut names = Vec::new();
        for entry in entries {
            let name = entry.map_err(Error::io(&path))?.file_name();
            if let Ok(name) = name.into_string()
                && !name.starts_with(TEMP_PREFIX)
            {
                names.push(name);
            }
        }
        Ok(names)
    }
}

/// Creates a folder only its owner can read. Transcripts can hold secrets.
pub(crate) fn create_private_dir(path: &std::path::Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path).map_err(Error::io(path))
}

/// Makes a rename survive a power cut. Windows has no equivalent for folders.
pub(crate) fn sync_dir(path: &std::path::Path) -> Result<()> {
    if cfg!(unix) {
        fs::File::open(path)
            .and_then(|dir| dir.sync_all())
            .map_err(Error::io(path))?;
    }
    Ok(())
}
