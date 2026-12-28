//! Comparing a host's copy of a session with the vault's, and moving it.

use std::{
    cmp::Ordering,
    collections::BTreeMap,
    fs::File,
    io::{BufRead as _, BufReader, Read as _, Seek as _, SeekFrom},
};

use serde::{Deserialize, Serialize};

use crate::{
    Error, Result,
    session::{LocalFile, LocalSession, SessionId, Staged, TRANSCRIPT, read_at},
    transcript::is_conversation,
    vault::{FileEntry, Revision, VaultSession, hash, piece_len},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionState {
    UpToDate,
    /// This host's copy is the vault's plus more: push.
    ChangesToPush,
    /// The vault's copy is this host's plus more: pull.
    UpdateAvailable,
    OnlyHere,
    OnlyInVault,
    /// Both continued from the same point. The user chooses.
    Diverged,
}

/// Whether Claude has the session open on this host. Claude would keep adding
/// to a copy it no longer matches, so an open session is never replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Open,
    Closed,
}

/// How one file on this host relates to the vault's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileState {
    Same,
    /// A transcript with the same conversation, but not the same housekeeping.
    SameConversation,
    /// Longer here.
    Ahead,
    /// Longer in the vault.
    Behind,
    /// As `Ahead`, but the vault's has some housekeeping of its own.
    AheadApart,
    /// As `Behind`, but this one has some housekeeping of its own.
    BehindApart,
    /// A log whose two copies continue differently.
    Diverged,
    /// Not a log, and different. It follows whichever way the logs go.
    Changed,
    OnlyHere,
    OnlyInVault,
}

/// A comparison, and what it was based on. Acting on it fails if either side
/// has changed since.
pub struct Comparison<'a> {
    local: LocalSession,
    vault: VaultSession<'a>,
    base: u64,
    revision: Revision,
    files: BTreeMap<String, LocalFile>,
    states: BTreeMap<String, FileState>,
    state: SessionState,
    in_git: Option<bool>,
    progress: Progress<'a>,
}

/// Told how many bytes are done, and out of how many, as files are copied.
pub type Progress<'a> = &'a dyn Fn(u64, u64);

pub fn compare<'a>(local: &LocalSession, vault: VaultSession<'a>) -> Result<Comparison<'a>> {
    let (base, revision) = vault.current()?;
    let files = local.files()?;
    let mut states = BTreeMap::new();
    for (name, file) in &files {
        let state = match revision.files.get(name) {
            Some(entry) => compare_file(name, file, entry, &vault)?,
            None => FileState::OnlyHere,
        };
        states.insert(name.clone(), state);
    }
    for name in revision.files.keys() {
        states.entry(name.clone()).or_insert(FileState::OnlyInVault);
    }
    if base == 0 && files.is_empty() {
        return Err(Error::NoSession(local.id().to_string()));
    }
    let state = if base == 0 {
        SessionState::OnlyHere
    } else if files.is_empty() {
        SessionState::OnlyInVault
    } else {
        combine(&states)
    };
    Ok(Comparison {
        local: local.clone(),
        vault,
        base,
        revision,
        files,
        states,
        state,
        in_git: None,
        progress: &|_, _| {},
    })
}

/// The logs decide. A file missing on one side never counts as a conflict:
/// Claude cleans up old files, and copying either way only adds.
fn combine(states: &BTreeMap<String, FileState>) -> SessionState {
    let any = |state| states.values().any(|s| *s == state);
    let ahead = any(FileState::Ahead) || any(FileState::AheadApart);
    let behind = any(FileState::Behind) || any(FileState::BehindApart);
    if any(FileState::Diverged) || (ahead && behind) {
        SessionState::Diverged
    } else if ahead {
        SessionState::ChangesToPush
    } else if behind {
        SessionState::UpdateAvailable
    } else if any(FileState::Changed) {
        SessionState::Diverged
    } else if any(FileState::OnlyHere) {
        SessionState::ChangesToPush
    } else if any(FileState::OnlyInVault) {
        SessionState::UpdateAvailable
    } else {
        SessionState::UpToDate
    }
}

fn is_log(name: &str) -> bool {
    // Claude always writes it in lower case.
    name.strip_suffix(".jsonl").is_some()
}

fn open(file: &LocalFile) -> Result<File> {
    File::open(&file.path).map_err(Error::io(&file.path))
}

/// How much of a file can be pushed: a log's complete lines, or all of it.
fn pushable_len(name: &str, file: &LocalFile, handle: &mut File) -> Result<u64> {
    if is_log(name) {
        file.complete_len(handle)
    } else {
        Ok(file.len)
    }
}

fn compare_file(
    name: &str,
    file: &LocalFile,
    entry: &FileEntry,
    vault: &VaultSession<'_>,
) -> Result<FileState> {
    let mut handle = open(file)?;
    let len = pushable_len(name, file, &mut handle)?;
    let vault_len: u64 = entry.pieces.iter().map(|piece| piece.len).sum();
    // A pull would drop a half-written line, so that has to match too.
    let len = if len < vault_len { file.len } else { len };
    let shared = shared_pieces(file, &mut handle, len, entry)?;
    let matches = shares_start(file, &mut handle, len, entry, shared, vault)?;
    let state = match len.cmp(&vault_len) {
        Ordering::Equal if matches => return Ok(FileState::Same),
        _ if !is_log(name) => return Ok(FileState::Changed),
        _ if !matches => FileState::Diverged,
        Ordering::Greater => FileState::Ahead,
        _ => FileState::Behind,
    };
    if name != TRANSCRIPT {
        return Ok(state);
    }
    let Some(parting) = parting(file, &mut handle, len, entry, shared, vault)? else {
        return Ok(state);
    };
    let here = conversation_here(file, &mut handle, parting.at, len)?;
    let there = conversation_there(parting, entry, vault)?;
    Ok(match (state, here, there) {
        (_, false, false) => FileState::SameConversation,
        (FileState::Diverged, true, false) => FileState::AheadApart,
        (FileState::Diverged, false, true) => FileState::BehindApart,
        _ => state,
    })
}

/// The pieces at the start of the vault's copy that are the same here.
#[derive(Clone, Copy)]
struct Shared {
    count: usize,
    len: u64,
}

fn shared_pieces(
    file: &LocalFile,
    handle: &mut File,
    len: u64,
    entry: &FileEntry,
) -> Result<Shared> {
    let mut shared = Shared { count: 0, len: 0 };
    for piece in &entry.pieces {
        if shared.len + piece.len > len {
            break;
        }
        let mut here = vec![0; piece_len(piece.len)];
        read_at(handle, shared.len, &mut here, &file.path)?;
        if hash(&here) != piece.hash {
            break;
        }
        shared.count += 1;
        shared.len += piece.len;
    }
    Ok(shared)
}

/// Whether the first `len` bytes here and the vault's copy agree for as long
/// as both last. Only a piece that `len` ends inside has to be fetched.
fn shares_start(
    file: &LocalFile,
    handle: &mut File,
    len: u64,
    entry: &FileEntry,
    shared: Shared,
    vault: &VaultSession<'_>,
) -> Result<bool> {
    let left = len - shared.len;
    let Some(piece) = entry.pieces.get(shared.count).filter(|_| left > 0) else {
        return Ok(true);
    };
    if piece.len <= left {
        return Ok(false);
    }
    let mut here = vec![0; piece_len(left)];
    read_at(handle, shared.len, &mut here, &file.path)?;
    Ok(vault.read_piece(piece)?.starts_with(&here))
}

/// Where two copies of a transcript stop being the same.
struct Parting {
    /// The start of the first line that differs, or that only one has.
    at: u64,
    /// The vault's copy from there to the end of the piece it is in.
    there: Vec<u8>,
    next_piece: usize,
}

/// `None` when that is too far back to be worth finding.
fn parting(
    file: &LocalFile,
    handle: &mut File,
    len: u64,
    entry: &FileEntry,
    shared: Shared,
    vault: &VaultSession<'_>,
) -> Result<Option<Parting>> {
    let mut there = match entry.pieces.get(shared.count) {
        Some(piece) => vault.read_piece(piece)?,
        None => Vec::new(),
    };
    let mut here = vec![0; there.len().min(piece_len(len - shared.len))];
    read_at(handle, shared.len, &mut here, &file.path)?;
    let same = here.iter().zip(&there).take_while(|(a, b)| a == b).count();
    let line = match here[..same].iter().rposition(|byte| *byte == b'\n') {
        Some(end) => end + 1,
        None if shared.len == 0 => 0,
        // The line may have started in the piece before.
        None => {
            let mut before = [0];
            read_at(handle, shared.len - 1, &mut before, &file.path)?;
            if before != *b"\n" {
                return Ok(None);
            }
            0
        }
    };
    Ok(Some(Parting {
        at: shared.len + line as u64,
        there: there.split_off(line),
        next_piece: shared.count + 1,
    }))
}

/// Whether anything was said here after `from`.
fn conversation_here(file: &LocalFile, handle: &mut File, from: u64, len: u64) -> Result<bool> {
    let error = || Error::io(&file.path);
    handle.seek(SeekFrom::Start(from)).map_err(error())?;
    for line in BufReader::new(handle.take(len - from)).split(b'\n') {
        if is_conversation(&line.map_err(error())?) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether anything was said in the vault's copy after `parting`.
fn conversation_there(
    parting: Parting,
    entry: &FileEntry,
    vault: &VaultSession<'_>,
) -> Result<bool> {
    let mut text = parting.there;
    let mut pieces = entry.pieces.iter().skip(parting.next_piece);
    loop {
        let complete = text.iter().rposition(|byte| *byte == b'\n');
        let rest = text.split_off(complete.map_or(0, |end| end + 1));
        if text.split(|byte| *byte == b'\n').any(is_conversation) {
            return Ok(true);
        }
        text = rest;
        match pieces.next() {
            Some(piece) => text.extend(vault.read_piece(piece)?),
            None => return Ok(is_conversation(&text)),
        }
    }
}

impl<'a> Comparison<'a> {
    pub fn state(&self) -> SessionState {
        self.state
    }

    /// The vault's current copy.
    pub fn saved(&self) -> &Revision {
        &self.revision
    }

    /// Notes whether the project is in a Git repository here, to save with it.
    #[must_use]
    pub fn in_git(mut self, in_git: bool) -> Self {
        self.in_git = Some(in_git);
        self
    }

    #[must_use]
    pub fn reporting(mut self, progress: Progress<'a>) -> Self {
        self.progress = progress;
        self
    }

    /// Saves this host's new work to the vault.
    pub fn push(self) -> Result<()> {
        self.require(&[SessionState::ChangesToPush, SessionState::OnlyHere])?;
        let revision = self.upload(false)?;
        self.vault.commit(self.base, &revision)
    }

    /// Brings the vault's new work to this host.
    pub fn pull(self, activity: Activity) -> Result<()> {
        self.require(&[SessionState::UpdateAvailable, SessionState::OnlyInVault])?;
        self.replace_local(activity)
    }

    /// Settles a diverged session with this host's copy. The vault's stays in
    /// its earlier revisions.
    pub fn use_this_hosts(self) -> Result<()> {
        self.require(&[SessionState::Diverged])?;
        let revision = self.upload(false)?;
        self.vault.commit(self.base, &revision)
    }

    /// Settles a diverged session with the vault's copy. This host's is saved
    /// in the vault first.
    pub fn use_the_vaults(self, activity: Activity) -> Result<()> {
        self.require(&[SessionState::Diverged])?;
        self.replace_local(activity)
    }

    /// Settles a diverged session by keeping both: this host's copy becomes a
    /// new session, whose ID is returned, and the vault's takes its place.
    pub fn keep_both(self, activity: Activity) -> Result<SessionId> {
        self.require(&[SessionState::Diverged])?;
        if activity == Activity::Open {
            return Err(Error::SessionOpen);
        }
        let copy = self.local.with_id(SessionId::random());
        if !copy.files()?.is_empty() {
            return Err(Error::SessionExists(copy.id().to_string()));
        }
        for (name, file) in transcript_last(&self.files) {
            let staged = Staged::write(copy.path_of(name)?, |out| {
                std::io::copy(&mut open(file)?, out)
                    .map(drop)
                    .map_err(Error::io(&file.path))
            })?;
            staged.commit(None)?;
        }
        let id = copy.id().clone();
        self.replace_local(activity)?;
        Ok(id)
    }

    fn require(&self, allowed: &[SessionState]) -> Result<()> {
        if allowed.contains(&self.state) {
            Ok(())
        } else {
            Err(Error::WrongState(self.state))
        }
    }

    /// Adds this host's content to the vault and describes it. Files that are
    /// only in the vault, or longer there, are kept as they are, unless
    /// `only_local`.
    fn upload(&self, only_local: bool) -> Result<Revision> {
        let mut revision = if only_local {
            Revision::default()
        } else {
            self.revision.clone()
        };
        revision.in_git = self.in_git.or(self.revision.in_git);
        let to_send: Vec<_> = self
            .files
            .iter()
            .filter(|(name, _)| {
                let vaults_will_do = matches!(
                    self.states[*name],
                    FileState::Behind | FileState::BehindApart | FileState::SameConversation
                );
                only_local || !vaults_will_do
            })
            .collect();
        let total = to_send.iter().map(|(_, file)| file.len).sum();
        let mut done = 0;
        for (name, file) in to_send {
            let known = self.revision.files.get(name);
            let mut handle = open(file)?;
            let end = if only_local {
                file.len
            } else {
                pushable_len(name, file, &mut handle)?
            };
            let mut entry = FileEntry::default();
            if let Some(known) = known {
                let shared = shared_pieces(file, &mut handle, end, known)?;
                entry
                    .pieces
                    .extend_from_slice(&known.pieces[..shared.count]);
            }
            let mut offset: u64 = entry.pieces.iter().map(|piece| piece.len).sum();
            while offset < end {
                (self.progress)(done + offset, total);
                let mut content = vec![0; piece_len(end - offset)];
                read_at(&mut handle, offset, &mut content, &file.path)?;
                entry.pieces.push(self.vault.add_piece(&content)?);
                offset += content.len() as u64;
            }
            done += file.len;
            (self.progress)(done, total);
            revision.files.insert(name.clone(), entry);
            if name == TRANSCRIPT {
                let about = file.about()?;
                revision.title = about.title;
                revision.branch = about.branch;
                revision.modified = file.modified_seconds();
            }
        }
        Ok(revision)
    }

    fn replace_local(&self, activity: Activity) -> Result<()> {
        if activity == Activity::Open {
            return Err(Error::SessionOpen);
        }
        let loses_work = self.states.values().any(|state| {
            matches!(
                state,
                FileState::Ahead
                    | FileState::AheadApart
                    | FileState::BehindApart
                    | FileState::Diverged
                    | FileState::Changed
            )
        });
        if loses_work {
            self.vault.save(&self.upload(true)?)?;
        }

        // Every file is complete and checked before the first is replaced.
        let mut staged = Vec::new();
        let to_bring: Vec<_> = transcript_last(&self.revision.files)
            .filter(|(name, _)| {
                !matches!(
                    self.states[*name],
                    FileState::Same | FileState::SameConversation
                )
            })
            .collect();
        let pieces = to_bring.iter().flat_map(|(_, entry)| &entry.pieces);
        let total = pieces.map(|piece| piece.len).sum();
        let mut done = 0;
        (self.progress)(done, total);
        for (name, entry) in to_bring {
            let file = Staged::write(self.local.path_of(name)?, |out| {
                for piece in &entry.pieces {
                    let content = self.vault.read_piece(piece)?;
                    out.write_all(&content).map_err(Error::io(name))?;
                    done += piece.len;
                    (self.progress)(done, total);
                }
                Ok(())
            })?;
            staged.push((name, file));
        }
        for (name, file) in staged {
            file.commit(self.files.get(name))?;
        }
        Ok(())
    }
}

/// The transcript goes last: until it is in place, Claude sees the old
/// session.
fn transcript_last<T>(files: &BTreeMap<String, T>) -> impl Iterator<Item = (&String, &T)> {
    let others = files.iter().filter(|(name, _)| *name != TRANSCRIPT);
    others.chain(files.get_key_value(TRANSCRIPT))
}
