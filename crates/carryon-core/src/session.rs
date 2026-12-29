//! A session's files on a host.

use std::{
    collections::BTreeMap,
    fmt, fs,
    fs::File,
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::{
    Error, Result, rollout,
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

/// The program a session belongs to.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
pub enum Tool {
    #[default]
    Claude,
    Codex,
}

/// A session on this host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundSession {
    pub tool: Tool,
    pub id: SessionId,
    /// The name of the folder it is in, which Claude makes from the project's
    /// path. Empty for Codex.
    pub folder: String,
    /// The project's path here, when a transcript mentions it. For Codex, the
    /// one it mentions last, which may be another host's.
    pub path: Option<String>,
    /// Or else what it was first asked.
    pub title: Option<String>,
    /// Whether nobody opened it, only `claude -p` or `codex exec`.
    pub automated: bool,
    /// Whether the user archived it in Claude. Codex's aren't found at all.
    pub archived: bool,
    /// Whether nothing was said in it.
    pub empty: bool,
    /// The Git branch it was last on. Codex only notes the first.
    pub branch: Option<String>,
    /// When its transcript last changed, in seconds since 1970.
    pub modified: u64,
    /// Subagent logs and tool results included.
    pub len: u64,
}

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

/// One session on this host. It may not exist yet.
#[derive(Debug, Clone)]
pub struct LocalSession {
    files: Files,
    id: SessionId,
}

#[derive(Debug, Clone)]
enum Files {
    /// In this project folder of Claude's.
    Claude(PathBuf),
    Codex(Rollout),
}

/// The one file of a Codex session.
#[derive(Debug, Clone)]
pub(crate) struct Rollout {
    /// `~/.codex/sessions`
    pub sessions: PathBuf,
    /// Where it is now, perhaps compressed.
    pub file: Option<PathBuf>,
    /// The name Codex has for the session.
    pub title: Option<String>,
}

/// A file as it was when the session was listed.
#[derive(Debug, Clone)]
pub(crate) struct LocalFile {
    pub path: PathBuf,
    /// Of the content, not compressed.
    pub len: u64,
    pub modified: SystemTime,
    unpacked: Option<Unpacked>,
}

/// The content of a file that is compressed. Dropping the last one removes it.
#[derive(Debug, Clone)]
struct Unpacked {
    content: Arc<tempfile::TempPath>,
    compressed_len: u64,
}

pub(crate) struct About {
    /// Or else what it was first asked.
    pub title: Option<String>,
    /// Whether nobody opened it: see [`transcript::is_automated`].
    pub automated: bool,
    /// See [`transcript::is_empty`].
    pub empty: bool,
    /// See [`transcript::branch`].
    pub branch: Option<String>,
}

impl LocalFile {
    /// The content, not compressed.
    pub(crate) fn open(&self) -> Result<File> {
        let path = match &self.unpacked {
            Some(unpacked) => &**unpacked.content,
            None => &self.path,
        };
        File::open(path).map_err(Error::io(&self.path))
    }

    /// The same file, with its content unpacked to a temporary one.
    fn unpacked(self) -> Result<Self> {
        let error = || Error::io(&self.path);
        let mut content = tempfile::NamedTempFile::new().map_err(error())?;
        let len = zstd::stream::read::Decoder::new(self.open()?)
            .and_then(|mut packed| io::copy(&mut packed, &mut content))
            .map_err(error())?;
        Ok(Self {
            unpacked: Some(Unpacked {
                content: Arc::new(content.into_temp_path()),
                compressed_len: self.len,
            }),
            len,
            ..self
        })
    }

    /// Whether the file is still as it was.
    fn is_unchanged(&self) -> Result<bool> {
        let len = match &self.unpacked {
            Some(unpacked) => unpacked.compressed_len,
            None => self.len,
        };
        let now = Self::at(self.path.clone())?;
        Ok(now.is_some_and(|now| now.len == len && now.modified == self.modified))
    }

    /// What the transcript that this is says about its session.
    pub(crate) fn about(&self) -> Result<About> {
        let mut file = self.open()?;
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
        let title = transcript::title(&end);
        Ok(About {
            empty: start.is_empty() && title.is_none() && transcript::is_empty(&end),
            title: title.or_else(|| transcript::first_prompt(&first[..])),
            automated: transcript::is_automated([&start[..], &end[..]]),
            branch: transcript::branch(&end),
        })
    }

    /// When it last changed, in seconds since 1970.
    pub(crate) fn modified_seconds(&self) -> u64 {
        seconds(self.modified)
    }
}

pub(crate) fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

impl LocalSession {
    /// `folder` is the project's folder in `~/.claude/projects`.
    pub fn new(folder: impl Into<PathBuf>, id: SessionId) -> Self {
        Self {
            files: Files::Claude(folder.into()),
            id,
        }
    }

    pub(crate) fn codex(rollout: Rollout, id: SessionId) -> Self {
        Self {
            files: Files::Codex(rollout),
            id,
        }
    }

    pub fn tool(&self) -> Tool {
        match self.files {
            Files::Claude(_) => Tool::Claude,
            Files::Codex(_) => Tool::Codex,
        }
    }

    pub fn id(&self) -> &SessionId {
        &self.id
    }

    /// The same place, for a session that doesn't exist yet.
    pub(crate) fn with_id(&self, id: SessionId) -> Self {
        let mut files = self.files.clone();
        if let Files::Codex(rollout) = &mut files {
            rollout.file = None;
            rollout.title = None;
        }
        Self { files, id }
    }

    /// Whether Codex has no name for the session here. It keeps names apart
    /// from the session's file, so they don't come with it.
    pub(crate) fn lacks_name(&self) -> bool {
        matches!(&self.files, Files::Codex(Rollout { title: None, .. }))
    }

    /// The Codex session whose file is now at `path`.
    pub(crate) fn at(mut self, path: PathBuf) -> Self {
        if let Files::Codex(rollout) = &mut self.files {
            rollout.file = Some(path);
        }
        self
    }

    /// What `file`, its transcript, says about it.
    pub(crate) fn about(&self, file: &LocalFile) -> Result<About> {
        let Files::Codex(rollout) = &self.files else {
            return file.about();
        };
        let about = rollout::about(&file.path)?;
        let prompt = about.and_then(|about| about.prompt);
        Ok(About {
            title: rollout.title.clone().or(prompt),
            automated: false,
            empty: false,
            branch: None,
        })
    }

    /// Where Codex keeps it, to put it in the same place on other hosts.
    pub(crate) fn place(&self) -> Option<String> {
        let Files::Codex(rollout) = &self.files else {
            return None;
        };
        let plain = plain(rollout.file.as_ref()?);
        let parts = plain.strip_prefix(&rollout.sessions).ok()?.iter();
        let parts: Option<Vec<_>> = parts.map(|part| part.to_str()).collect();
        Some(parts?.join("/"))
    }

    /// Whether it is no use without another session's file.
    pub(crate) fn needs_another(&self, transcript: &LocalFile) -> Result<bool> {
        Ok(
            self.tool() == Tool::Codex
                && rollout::needs_another(BufReader::new(transcript.open()?)),
        )
    }

    /// Where the vault's file `name` goes on this host. The vault may have
    /// been written by another machine, so neither a name nor the `place` of
    /// a Codex session can be trusted to stay inside the session.
    pub(crate) fn path_of(&self, name: &str, place: Option<&str>) -> Result<PathBuf> {
        let folder = match &self.files {
            Files::Claude(folder) => folder,
            Files::Codex(rollout) => {
                let place = place.filter(|place| rollout::is_place_of(place, &self.id));
                return match (&rollout.file, place) {
                    _ if name != TRANSCRIPT => Err(Error::BadVault(format!("file name {name:?}"))),
                    (Some(file), _) => Ok(plain(file)),
                    (None, Some(place)) => Ok(rollout.sessions.join(place)),
                    (None, None) => Err(Error::BadVault("where Codex keeps a session".into())),
                };
            }
        };
        if name == TRANSCRIPT {
            return Ok(folder.join(format!("{}.jsonl", self.id)));
        }
        let bad = |part: &str| {
            part.is_empty() || part == "." || part == ".." || part.contains(['\\', ':', '\0'])
        };
        match name.strip_prefix(COMPANIONS) {
            Some(rest) if !rest.split('/').any(bad) => {
                Ok(folder.join(self.id.to_string()).join(rest))
            }
            _ => Err(Error::BadVault(format!("file name {name:?}"))),
        }
    }

    /// Every file of the session, by its name in the vault.
    pub(crate) fn files(&self) -> Result<BTreeMap<String, LocalFile>> {
        let mut files = BTreeMap::new();
        let transcript = match &self.files {
            Files::Claude(folder) => {
                collect(&folder.join(self.id.to_string()), COMPANIONS, &mut files)?;
                LocalFile::at(folder.join(format!("{}.jsonl", self.id)))?
            }
            Files::Codex(Rollout { file: None, .. }) => None,
            Files::Codex(Rollout {
                file: Some(file), ..
            }) => match LocalFile::at(file.clone())? {
                Some(packed) if rollout::is_compressed(file) => Some(packed.unpacked()?),
                plain => plain,
            },
        };
        if let Some(file) = transcript {
            files.insert(TRANSCRIPT.into(), file);
        }
        Ok(files)
    }
}

/// Where Codex keeps a session's file when it isn't compressed.
fn plain(file: &Path) -> PathBuf {
    if rollout::is_compressed(file) {
        file.with_extension("")
    } else {
        file.into()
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
                unpacked: None,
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
/// It is closed, as a session can have more files than may be open at once:
/// macOS allows 256.
pub(crate) struct Staged {
    temp: tempfile::TempPath,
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
        Ok(Self {
            temp: temp.into_temp_path(),
            path,
        })
    }

    /// Puts the file in place, if what is there is still `expected`.
    pub(crate) fn commit(self, expected: Option<&LocalFile>) -> Result<()> {
        let unchanged = match expected {
            Some(file) => file.is_unchanged()?,
            None => LocalFile::at(self.path.clone())?.is_none(),
        };
        if !unchanged {
            return Err(Error::LocalChanged);
        }
        let result = match expected {
            Some(file) if file.path == self.path => self.temp.persist(&self.path),
            _ => self.temp.persist_noclobber(&self.path),
        };
        result.map_err(|e| Error::io(&self.path)(e.error))?;
        // This one takes the place of a compressed one.
        if let Some(old) = expected.filter(|file| file.path != self.path) {
            fs::remove_file(&old.path).map_err(Error::io(&old.path))?;
        }
        sync_dir(self.path.parent().unwrap_or(Path::new(".")))
    }
}
