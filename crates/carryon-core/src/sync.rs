//! Comparing a host's copy of a session with the vault's, and moving it.

use std::{
    cmp::Ordering,
    collections::BTreeMap,
    fs::File,
    io::{BufRead as _, BufReader, Read as _, Seek as _, SeekFrom, Write},
};

use serde::{Deserialize, Serialize};

use crate::{
    Error, Result,
    session::{LocalFile, LocalSession, SessionId, Staged, TRANSCRIPT, Tool, read_at},
    transcript::{is_conversation, last_said},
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

/// What tells the two copies of a diverged session apart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Apart {
    /// When something was last said here, in seconds since 1970.
    pub said: Option<u64>,
    /// The same for the vault's copy.
    pub vault_said: Option<u64>,
    /// The size of the vault's copy.
    pub vault_size: u64,
    /// Whether this copy is the older one, and the vault has all of it beside
    /// the current one. There is nothing left to choose then.
    pub settled: bool,
}

/// How many of the latest revisions to look for this host's copy in.
const LOOK_BACK: usize = 10;

/// Whether Claude or Codex has the session open on this host. It would keep
/// adding to a copy it no longer matches, so an open session is never replaced.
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
    let mut handle = file.open()?;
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

    /// Settles a diverged session with this host's copy. The vault's is kept
    /// beside it, so hosts that still have that one know it isn't lost.
    pub fn use_this_hosts(self) -> Result<()> {
        self.require(&[SessionState::Diverged])?;
        let revision = self.upload(false)?;
        self.vault.save(&self.revision)?;
        self.vault.commit(self.base, &revision)
    }

    /// Settles a diverged session without changing either copy: this host's is
    /// kept in the vault, beside the current one.
    pub fn set_aside(self) -> Result<()> {
        self.require(&[SessionState::Diverged])?;
        self.vault.save(&self.upload(true)?)
    }

    /// Settles a diverged session with the vault's copy. This host's is saved
    /// in the vault first.
    pub fn use_the_vaults(self, activity: Activity) -> Result<()> {
        self.require(&[SessionState::Diverged])?;
        self.replace_local(activity)
    }

    /// Settles a diverged session by keeping both: this host's copy becomes a
    /// new session, whose ID is returned, and the vault's takes its place.
    /// Codex can't have a copy replaced by a different one, so there it is the
    /// vault's that becomes the new session.
    pub fn keep_both(self, activity: Activity) -> Result<SessionId> {
        self.require(&[SessionState::Diverged])?;
        if self.local.tool() == Tool::Codex {
            let id = self.add_vaults_copy()?;
            self.use_this_hosts()?;
            return Ok(id);
        }
        if activity == Activity::Open {
            return Err(Error::SessionOpen);
        }
        let copy = self.local.with_id(SessionId::random());
        if !copy.files()?.is_empty() {
            return Err(Error::SessionExists(copy.id().to_string()));
        }
        for (name, file) in transcript_last(&self.files) {
            let staged = Staged::write(copy.path_of(name, None)?, |out| {
                std::io::copy(&mut file.open()?, out)
                    .map(drop)
                    .map_err(Error::io(&file.path))
            })?;
            staged.commit(None)?;
        }
        let id = copy.id().clone();
        self.replace_local(activity)?;
        Ok(id)
    }

    /// Adds the vault's copy of a Codex session here under a new ID. Codex
    /// goes by the ID inside the file, so it is changed there too. The vault
    /// gets it as well: it is what knows which project here that is, as the
    /// copy may only mention another host's folder.
    fn add_vaults_copy(&self) -> Result<SessionId> {
        let old = self.local.id().to_string();
        let mut copy = self.local.with_id(SessionId::random());
        let id = copy.id().clone();
        let place = self.revision.place.as_deref();
        let place = place.map(|place| place.replace(&old, &id.to_string()));
        for (name, entry) in &self.revision.files {
            let path = copy.path_of(name, place.as_deref())?;
            let staged = Staged::write(path.clone(), |out| {
                let mut renamed = Renamed::new(&old, &id, out);
                for piece in &entry.pieces {
                    let content = self.vault.read_piece(piece)?;
                    renamed.add(&content).map_err(Error::io(name))?;
                }
                renamed.finish().map_err(Error::io(name))
            })?;
            staged.commit(None)?;
            copy = copy.at(path);
        }
        let mut added = compare(&copy, self.vault.beside(&id))?;
        added.in_git = self.revision.in_git;
        added.revision.title.clone_from(&self.revision.title);
        added.push()?;
        Ok(id)
    }

    /// The name the vault has for the session, when Codex has none here.
    pub fn name_in_vault(&self) -> Option<&str> {
        self.revision.title().filter(|_| self.local.lacks_name())
    }

    /// What to choose between, if the session diverged.
    pub fn apart(&self) -> Result<Option<Apart>> {
        if self.state != SessionState::Diverged {
            return Ok(None);
        }
        let mut said = None;
        if let Some(file) = self.files.get(TRANSCRIPT) {
            let len = piece_len(file.len);
            let mut end = vec![0; len];
            read_at(
                &mut file.open()?,
                file.len - len as u64,
                &mut end,
                &file.path,
            )?;
            said = last_said(&end);
        }
        let mut vault_said = None;
        if let Some(entry) = self.revision.files.get(TRANSCRIPT) {
            // The last piece can be a short one.
            for piece in entry.pieces.iter().rev().take(2) {
                vault_said = last_said(&self.vault.read_piece(piece)?);
                if vault_said.is_some() {
                    break;
                }
            }
        }
        Ok(Some(Apart {
            said,
            vault_said,
            vault_size: self.revision.size(),
            settled: said <= vault_said && self.is_kept()?,
        }))
    }

    /// Whether the vault has everything in this host's copy, though it isn't
    /// the current one.
    fn is_kept(&self) -> Result<bool> {
        let mut hashes = Hashes::new();
        for name in self.vault.saved()? {
            if self.is_in(&self.vault.saved_revision(&name)?, &mut hashes)? {
                return Ok(true);
            }
        }
        let numbers = self.vault.revisions()?;
        for number in numbers.into_iter().rev().take(LOOK_BACK) {
            if number != self.base && self.is_in(&self.vault.revision(number)?, &mut hashes)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether `revision` has all that is here, apart from what a transcript
    /// gains by being opened.
    fn is_in(&self, revision: &Revision, hashes: &mut Hashes) -> Result<bool> {
        for (name, file) in &self.files {
            let Some(entry) = revision.files.get(name) else {
                return Ok(false);
            };
            let mut handle = file.open()?;
            let mut at = 0;
            for piece in &entry.pieces {
                if at + piece.len > file.len {
                    return Ok(false);
                }
                let part = (name.clone(), at, piece.len);
                if !hashes.contains_key(&part) {
                    let mut content = vec![0; piece_len(piece.len)];
                    read_at(&mut handle, at, &mut content, &file.path)?;
                    hashes.insert(part.clone(), hash(&content));
                }
                if hashes[&part] != piece.hash {
                    return Ok(false);
                }
                at += piece.len;
            }
            let more = at < file.len;
            if more && (name != TRANSCRIPT || conversation_here(file, &mut handle, at, file.len)?) {
                return Ok(false);
            }
        }
        Ok(true)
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
        if let Some(transcript) = self.files.get(TRANSCRIPT)
            && self.local.needs_another(transcript)?
        {
            return Err(Error::Fork);
        }
        revision.place = self.local.place().or(revision.place);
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
            let mut handle = file.open()?;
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
                let about = self.local.about(file)?;
                // Better than what it was first asked.
                let known = self.name_in_vault().map(Into::into);
                revision.title = known.or(about.title);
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
        // Codex keeps an index of each session, which it only ever adds to.
        // Settings it added on opening are fine, but not other work.
        let only_behind = [SessionState::UpdateAvailable, SessionState::OnlyInVault];
        if self.local.tool() == Tool::Codex && !only_behind.contains(&self.state) {
            return Err(Error::WouldMix);
        }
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
            let path = self.local.path_of(name, self.revision.place.as_deref())?;
            let file = Staged::write(path, |out| {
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

/// Of parts of this host's files, by name, start and length, so that looking
/// through many revisions reads each part once.
type Hashes = BTreeMap<(String, u64, u64), String>;

/// Writes text with one session ID in place of another. They are as long, so
/// everything stays where it was.
struct Renamed<'a> {
    old: &'a [u8],
    new: String,
    /// The end so far, where an ID may have started.
    rest: Vec<u8>,
    out: &'a mut dyn Write,
}

impl<'a> Renamed<'a> {
    fn new(old: &'a str, new: &SessionId, out: &'a mut dyn Write) -> Self {
        Self {
            old: old.as_bytes(),
            new: new.to_string(),
            rest: Vec::new(),
            out,
        }
    }

    fn add(&mut self, content: &[u8]) -> std::io::Result<()> {
        self.rest.extend_from_slice(content);
        let len = self.old.len();
        let mut at = 0;
        while at + len <= self.rest.len() {
            if self.rest[at..].starts_with(self.old) {
                self.rest[at..at + len].copy_from_slice(self.new.as_bytes());
                at += len;
            } else {
                at += 1;
            }
        }
        let keep = self.rest.split_off(at);
        self.out.write_all(&self.rest)?;
        self.rest = keep;
        Ok(())
    }

    fn finish(self) -> std::io::Result<()> {
        self.out.write_all(&self.rest)
    }
}

/// The transcript goes last: until it is in place, Claude sees the old
/// session.
fn transcript_last<T>(files: &BTreeMap<String, T>) -> impl Iterator<Item = (&String, &T)> {
    let others = files.iter().filter(|(name, _)| *name != TRANSCRIPT);
    others.chain(files.get_key_value(TRANSCRIPT))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_is_changed_wherever_the_text_is_split() {
        let old = "0def2f6f-a8a3-7660-8118-7a4e36b843da";
        let new = SessionId::random();
        let text = format!("{old}0def{old}{old} x {old}0def2f6f");
        let expected = text.replace(old, &new.to_string());
        for at in 0..=text.len() {
            let mut out = Vec::new();
            let mut renamed = Renamed::new(old, &new, &mut out);
            renamed.add(&text.as_bytes()[..at]).unwrap();
            renamed.add(&text.as_bytes()[at..]).unwrap();
            renamed.finish().unwrap();
            assert_eq!(String::from_utf8(out).unwrap(), expected, "at {at}");
        }
    }
}
