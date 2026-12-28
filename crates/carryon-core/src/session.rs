//! A session's files on a host.

use std::{
    collections::BTreeMap,
    fmt, fs,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::{
    Error, Result,
    store::{create_private_dir, sync_dir},
    transcript,
};

/// The transcript's name in the vault. Everything else is under
/// [`COMPANIONS`].
pub(crate) const TRANSCRIPT: &str = "transcript.jsonl";
/// Subagent logs and tool results: `<session id>/` on a host.
const COMPANIONS: &str = "session/";
/// How much of each end of a transcript to read. Claude repeats the title
/// every turn, and has only settings and hooks before the first prompt.
const ABOUT_WITHIN: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SessionId(String);

impl TryFrom<String> for SessionId {
    type Error = Error;

    fn try_from(id: String) -> Result<Self> {
        Self::new(&id)
    }
}

impl From<SessionId> for String {
    fn from(id: SessionId) -> Self {
        id.0
    }
}

impl SessionId {
    pub fn new(id: &str) -> Result<Self> {
        uuid::Uuid::try_parse(id)
            .ok()
            .filter(|uuid| uuid.hyphenated().to_string() == id)
            .map(|_| Self(id.into()))
            .ok_or_else(|| Error::Invalid {
                what: "session ID",
                value: id.into(),
            })
    }

    pub(crate) fn random() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One session inside one of Claude's project folders. It may not exist yet.
#[derive(Debug, Clone)]
pub struct LocalSession {
    folder: PathBuf,
    id: SessionId,
}

/// A file as it was when the session was listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LocalFile {
    pub path: PathBuf,
    pub len: u64,
    pub modified: SystemTime,
}

pub(crate) struct About {
    /// Or else what it was first asked.
    pub title: Option<String>,
    /// Whether nobody opened it: see [`transcript::is_automated`].
    pub automated: bool,
    /// See [`transcript::branch`].
    pub branch: Option<String>,
}

impl LocalFile {
    /// What the transcript that this is says about its session.
    pub(crate) fn about(&self) -> Result<About> {
        let mut file = File::open(&self.path).map_err(Error::io(&self.path))?;
        let mut read = |offset, len| {
            let mut part = vec![0; len];
            read_at(&mut file, offset, &mut part, &self.path)?;
            Ok(part)
        };
        let len = usize::try_from(self.len).map_or(ABOUT_WITHIN, |len| len.min(ABOUT_WITHIN));
        let end = read(self.len - len as u64, len)?;
        // A short one is all in `end`.
        let start = if self.len > len as u64 {
            read(0, len)?
        } else {
            Vec::new()
        };
        let first = if start.is_empty() { &end } else { &start };
        Ok(About {
            title: transcript::title(&end).or_else(|| transcript::first_prompt(&first[..])),
            automated: transcript::is_automated([&start[..], &end[..]]),
            branch: transcript::branch(&end),
        })
    }

    /// When it last changed, in seconds since 1970.
    pub(crate) fn modified_seconds(&self) -> u64 {
        self.modified
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs())
    }
}

impl LocalSession {
    /// `folder` is the project's folder in `~/.claude/projects`.
    pub fn new(folder: impl Into<PathBuf>, id: SessionId) -> Self {
        Self {
            folder: folder.into(),
            id,
        }
    }

    pub fn id(&self) -> &SessionId {
        &self.id
    }

    pub fn transcript(&self) -> PathBuf {
        self.folder.join(format!("{}.jsonl", self.id))
    }

    pub(crate) fn with_id(&self, id: SessionId) -> Self {
        Self::new(&self.folder, id)
    }

    /// Where the vault's file `name` goes on this host. The vault may have
    /// been written by another machine, so a name can't be trusted to stay
    /// inside the session.
    pub(crate) fn path_of(&self, name: &str) -> Result<PathBuf> {
        if name == TRANSCRIPT {
            return Ok(self.transcript());
        }
        let bad = |part: &str| {
            part.is_empty() || part == "." || part == ".." || part.contains(['\\', ':', '\0'])
        };
        match name.strip_prefix(COMPANIONS) {
            Some(rest) if !rest.split('/').any(bad) => {
                Ok(self.folder.join(self.id.to_string()).join(rest))
            }
            _ => Err(Error::BadVault(format!("file name {name:?}"))),
        }
    }

    /// Every file of the session, by its name in the vault.
    pub(crate) fn files(&self) -> Result<BTreeMap<String, LocalFile>> {
        let mut files = BTreeMap::new();
        if let Some(file) = LocalFile::at(self.transcript())? {
            files.insert(TRANSCRIPT.into(), file);
        }
        collect(
            &self.folder.join(self.id.to_string()),
            COMPANIONS,
            &mut files,
        )?;
        Ok(files)
    }
}

/// Adds the files under `folder`. Links are skipped, so nothing outside the
/// session is ever read.
fn collect(folder: &Path, prefix: &str, files: &mut BTreeMap<String, LocalFile>) -> Result<()> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(Error::io(folder)(e)),
    };
    for entry in entries {
        let entry = entry.map_err(Error::io(folder))?;
        let path = entry.path();
        let kind = entry.file_type().map_err(Error::io(&path))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|name| Error::Invalid {
                what: "file name",
                value: name.to_string_lossy().into(),
            })?;
        if name.starts_with(TEMP_PREFIX) {
            continue;
        }
        if kind.is_dir() {
            collect(&path, &format!("{prefix}{name}/"), files)?;
        } else if kind.is_file()
            && let Some(file) = LocalFile::at(path)?
        {
            files.insert(format!("{prefix}{name}"), file);
        }
    }
    Ok(())
}

impl LocalFile {
    fn at(path: PathBuf) -> Result<Option<Self>> {
        match fs::metadata(&path) {
            Ok(meta) => Ok(Some(Self {
                len: meta.len(),
                modified: meta.modified().map_err(Error::io(&path))?,
                path,
            })),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Error::io(path)(e)),
        }
    }

    /// The length up to the end of the last complete line. Claude may be in
    /// the middle of writing the next one.
    pub(crate) fn complete_len(&self, file: &mut File) -> Result<u64> {
        let mut end = self.len;
        let mut buffer = vec![0; 64 * 1024];
        while end > 0 {
            let len = buffer.len().min(usize::try_from(end).unwrap_or(usize::MAX));
            let start = end - len as u64;
            let chunk = &mut buffer[..len];
            read_at(file, start, chunk, &self.path)?;
            if let Some(at) = chunk.iter().rposition(|byte| *byte == b'\n') {
                return Ok(start + at as u64 + 1);
            }
            end = start;
        }
        Ok(0)
    }
}

/// Fills `buffer` from `offset`. A file that has become shorter has changed.
pub(crate) fn read_at(file: &mut File, offset: u64, buffer: &mut [u8], path: &Path) -> Result<()> {
    file.seek(SeekFrom::Start(offset))
        .and_then(|_| file.read_exact(buffer))
        .map_err(|e| match e.kind() {
            io::ErrorKind::UnexpectedEof => Error::LocalChanged,
            _ => Error::io(path)(e),
        })
}

const TEMP_PREFIX: &str = ".carryon-";

/// A complete new version of a file, not yet in place. Dropping it removes it.
pub(crate) struct Staged {
    temp: tempfile::NamedTempFile,
    path: PathBuf,
}

impl Staged {
    pub(crate) fn write(
        path: PathBuf,
        fill: impl FnOnce(&mut dyn Write) -> Result<()>,
    ) -> Result<Self> {
        let folder = path.parent().unwrap_or(Path::new("."));
        create_private_dir(folder)?;
        let mut temp = tempfile::Builder::new()
            .prefix(TEMP_PREFIX)
            .tempfile_in(folder)
            .map_err(Error::io(folder))?;
        fill(&mut temp)?;
        temp.as_file().sync_all().map_err(Error::io(&path))?;
        Ok(Self { temp, path })
    }

    /// Puts the file in place, if what is there is still `expected`.
    pub(crate) fn commit(self, expected: Option<&LocalFile>) -> Result<()> {
        if LocalFile::at(self.path.clone())?.as_ref() != expected {
            return Err(Error::LocalChanged);
        }
        let result = match expected {
            Some(_) => self.temp.persist(&self.path),
            None => self.temp.persist_noclobber(&self.path),
        };
        result.map_err(|e| Error::io(&self.path)(e.error))?;
        sync_dir(self.path.parent().unwrap_or(Path::new(".")))
    }
}
