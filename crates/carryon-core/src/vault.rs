//! What a vault holds.
//!
//! ```text
//! vault.json                          the format version
//! projects/<root>/<path>/sessions/<session id>/    from Claude Code
//! projects/<root>/<path>/codex/<session id>/       from Codex, the same inside
//!   revisions/00000001.json           each push; the highest is current
//!   saved/<hash>.json                 copies kept before being replaced
//!   pieces/<hash>.zst                 compressed content
//! ```
//!
//! Each revision lists every file as a run of pieces. A push adds pieces for
//! the new bytes and one revision. Two machines can't create the same
//! revision, so the second to push finds out.

use std::{collections::BTreeMap, fmt::Write as _};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    Error, Result,
    path::ProjectKey,
    session::{SessionId, Tool},
    store::Store,
};

const FORMAT: u32 = 1;
/// The most content one piece holds, and so the most kept in memory.
const PIECE_LEN: usize = 8 * 1024 * 1024;

/// How much of the next `left` bytes goes in one piece.
pub(crate) fn piece_len(left: u64) -> usize {
    usize::try_from(left).map_or(PIECE_LEN, |left| left.min(PIECE_LEN))
}

#[derive(Serialize, Deserialize)]
struct VaultInfo {
    format: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Piece {
    /// SHA-256 of the content, before compression.
    pub hash: String,
    pub len: u64,
}

/// A file's content, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FileEntry {
    pub pieces: Vec<Piece>,
}

/// One version of a session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revision {
    /// As it was when this was saved, so a host without the session can show
    /// what it is.
    pub(crate) title: Option<String>,
    /// When the transcript last changed, in seconds since 1970.
    pub(crate) modified: u64,
    /// Whether the project was in a Git repository on the host that saved
    /// this. `None` from before Carryon looked.
    #[serde(default)]
    pub(crate) in_git: Option<bool>,
    /// The Git branch the session was last on. `None` when it was on none, or
    /// from before Carryon looked.
    #[serde(default)]
    pub(crate) branch: Option<String>,
    /// Where Codex keeps its file, under `~/.codex/sessions`. `None` for
    /// Claude Code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) place: Option<String>,
    pub(crate) files: BTreeMap<String, FileEntry>,
}

impl Revision {
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub fn modified(&self) -> u64 {
        self.modified
    }

    pub fn branch(&self) -> Option<&str> {
        self.branch.as_deref()
    }

    pub fn in_git(&self) -> Option<bool> {
        self.in_git
    }

    /// The size of all its files.
    pub fn size(&self) -> u64 {
        let pieces = self.files.values().flat_map(|file| &file.pieces);
        pieces.map(|piece| piece.len).sum()
    }
}

pub struct Vault<S> {
    store: S,
}

/// One session in a vault. It may not exist yet.
pub struct VaultSession<'a> {
    store: &'a dyn Store,
    prefix: String,
}

impl<S: Store> Vault<S> {
    /// Opens the vault in `store`, starting one if it is empty.
    pub fn open(store: S) -> Result<Self> {
        const KEY: &str = "vault.json";
        store.create(KEY, &to_json(&VaultInfo { format: FORMAT })?)?;
        let bytes = store
            .read(KEY)?
            .ok_or_else(|| Error::BadVault(format!("{KEY} is missing")))?;
        let info: VaultInfo = from_json(KEY, &bytes)?;
        if info.format > FORMAT {
            return Err(Error::NewerVault {
                found: info.format,
                supported: FORMAT,
            });
        }
        Ok(Self { store })
    }

    pub fn session(&self, tool: Tool, project: &ProjectKey, id: &SessionId) -> VaultSession<'_> {
        VaultSession {
            store: &self.store,
            prefix: format!("{}/{}/{id}", project.vault_prefix(), folder(tool)),
        }
    }

    /// The projects with something saved.
    pub fn projects(&self) -> Result<Vec<ProjectKey>> {
        let mut projects = Vec::new();
        for root in self.store.list("projects")? {
            for path in self.store.list(&format!("projects/{root}"))? {
                projects.extend(ProjectKey::from_vault(&root, &path));
            }
        }
        Ok(projects)
    }

    /// The sessions of `tool` saved for `project`.
    pub fn sessions(&self, tool: Tool, project: &ProjectKey) -> Result<Vec<SessionId>> {
        let names = self
            .store
            .list(&format!("{}/{}", project.vault_prefix(), folder(tool)))?;
        Ok(names
            .iter()
            .filter_map(|id| SessionId::new(id).ok())
            .collect())
    }
}

impl<'a> VaultSession<'a> {
    /// Another session of the same project.
    pub(crate) fn beside(&self, id: &SessionId) -> VaultSession<'a> {
        let folder = self
            .prefix
            .rsplit_once('/')
            .map_or("", |(folder, _)| folder);
        VaultSession {
            store: self.store,
            prefix: format!("{folder}/{id}"),
        }
    }

    /// Every revision's number, oldest first.
    pub fn revisions(&self) -> Result<Vec<u64>> {
        let names = self.store.list(&format!("{}/revisions", self.prefix))?;
        let mut numbers: Vec<u64> = names
            .iter()
            .filter_map(|name| name.strip_suffix(".json")?.parse().ok())
            .collect();
        numbers.sort_unstable();
        Ok(numbers)
    }

    pub fn revision(&self, number: u64) -> Result<Revision> {
        self.read_revision(&self.revision_key(number))
    }

    /// The names of copies kept before they were replaced.
    pub fn saved(&self) -> Result<Vec<String>> {
        let names = self.store.list(&format!("{}/saved", self.prefix))?;
        Ok(names
            .iter()
            .filter_map(|name| Some(name.strip_suffix(".json")?.into()))
            .collect())
    }

    pub fn saved_revision(&self, name: &str) -> Result<Revision> {
        self.read_revision(&format!("{}/saved/{name}.json", self.prefix))
    }

    /// The current revision and its number, or an empty one numbered 0.
    pub fn current(&self) -> Result<(u64, Revision)> {
        match self.revisions()?.last() {
            Some(&number) => Ok((number, self.revision(number)?)),
            None => Ok((0, Revision::default())),
        }
    }

    /// Adds the revision after `base`, unless another machine already has.
    pub(crate) fn commit(&self, base: u64, revision: &Revision) -> Result<()> {
        if self
            .store
            .create(&self.revision_key(base + 1), &to_json(revision)?)?
        {
            Ok(())
        } else {
            Err(Error::VaultChanged)
        }
    }

    /// Keeps `revision` without making it current.
    pub(crate) fn save(&self, revision: &Revision) -> Result<()> {
        let json = to_json(revision)?;
        let key = format!("{}/saved/{}.json", self.prefix, hash(&json));
        self.store.create(&key, &json)?;
        Ok(())
    }

    pub(crate) fn add_piece(&self, content: &[u8]) -> Result<Piece> {
        let piece = Piece {
            hash: hash(content),
            len: content.len() as u64,
        };
        let key = self.piece_key(&piece);
        // It may have to travel to the vault, so don't send it twice.
        if self.store.contains(&key)? {
            return Ok(piece);
        }
        let compressed = zstd::bulk::compress(content, 3).map_err(Error::io(&key))?;
        self.store.create(&key, &compressed)?;
        Ok(piece)
    }

    /// A piece's content, checked against its hash.
    pub(crate) fn read_piece(&self, piece: &Piece) -> Result<Vec<u8>> {
        let bad = |why: &str| Error::BadVault(format!("piece {} {why}", piece.hash));
        let compressed = self
            .store
            .read(&self.piece_key(piece))?
            .ok_or_else(|| bad("is missing"))?;
        let content = zstd::bulk::decompress(&compressed, piece_len(piece.len))
            .map_err(|_| bad("is damaged"))?;
        if content.len() as u64 != piece.len || hash(&content) != piece.hash {
            return Err(bad("is damaged"));
        }
        Ok(content)
    }

    fn read_revision(&self, key: &str) -> Result<Revision> {
        let bytes = self
            .store
            .read(key)?
            .ok_or_else(|| Error::BadVault(format!("{key} is missing")))?;
        let revision: Revision = from_json(key, &bytes)?;
        let pieces = revision.files.values().flat_map(|file| &file.pieces);
        for piece in pieces {
            if piece.len == 0 || piece.len > PIECE_LEN as u64 {
                return Err(Error::BadVault(format!("{key} has a bad piece size")));
            }
            // The hash becomes part of a path.
            if piece.hash.len() != 64 || !piece.hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(Error::BadVault(format!("{key} has a bad hash")));
            }
        }
        Ok(revision)
    }

    fn revision_key(&self, number: u64) -> String {
        format!("{}/revisions/{number:08}.json", self.prefix)
    }

    fn piece_key(&self, piece: &Piece) -> String {
        format!("{}/pieces/{}.zst", self.prefix, piece.hash)
    }
}

/// Apart, so that a Carryon from before Codex doesn't take one for Claude's.
fn folder(tool: Tool) -> &'static str {
    match tool {
        Tool::Claude => "sessions",
        Tool::Codex => "codex",
    }
}

pub(crate) fn hash(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().fold(String::new(), |mut hex, byte| {
        // Writing to a string cannot fail.
        let _ = write!(hex, "{byte:02x}");
        hex
    })
}

fn to_json(value: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec_pretty(value).map_err(|e| Error::BadVault(e.to_string()))
}

fn from_json<T: serde::de::DeserializeOwned>(key: &str, bytes: &[u8]) -> Result<T> {
    serde_json::from_slice(bytes).map_err(|e| Error::BadVault(format!("{key}: {e}")))
}
