//! Claude's own folder on a host: which sessions are there, and which are open.

use std::{
    env, fs,
    fs::File,
    io::{self, BufReader, Read as _},
    path::{Path, PathBuf},
};

use serde::Deserialize;

use crate::{
    Error, Result,
    path::claude_folder,
    session::{FoundSession, LocalSession, SessionId, TRANSCRIPT, Tool},
    sync::Activity,
    transcript,
};

/// How far into a transcript to look for its project's path. Claude writes it
/// near the start.
const PATH_WITHIN: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ClaudeHome {
    folder: PathBuf,
}

/// What Claude writes about each running session.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Running {
    pid: u32,
    session_id: String,
}

impl ClaudeHome {
    /// The folder Claude uses for this user.
    pub fn find() -> Option<Self> {
        let folder = match env::var_os("CLAUDE_CONFIG_DIR") {
            Some(folder) => folder.into(),
            None => env::home_dir()?.join(".claude"),
        };
        Some(Self::new(folder))
    }

    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
        }
    }

    /// The session `id` of the project at `path`. It may not exist yet.
    pub fn session(&self, path: &str, id: SessionId) -> Result<LocalSession> {
        let folder = self.folder.join("projects").join(claude_folder(path)?);
        Ok(LocalSession::new(folder, id))
    }

    /// Every session here, in no particular order.
    pub fn sessions(&self) -> Result<Vec<FoundSession>> {
        let mut found = Vec::new();
        for folder in entries(&self.folder.join("projects"))? {
            let first = found.len();
            let mut path = None;
            for transcript in entries(&folder)? {
                let Some(id) = session_id(&transcript) else {
                    continue;
                };
                if path.is_none() {
                    path = project_path(&transcript, &folder)?;
                }
                found.extend(describe(&folder, id)?);
            }
            for session in &mut found[first..] {
                session.path.clone_from(&path);
            }
        }
        Ok(found)
    }

    /// Deletes `session`, one of [`Self::sessions`], for good, unless it is open
    /// or has changed since `modified`.
    pub fn delete(&self, session: &FoundSession, modified: u64) -> Result<()> {
        if self.activity(&session.id)? == Activity::Open {
            return Err(Error::SessionOpen);
        }
        if session.modified != modified {
            return Err(Error::LocalChanged);
        }
        let id = session.id.to_string();
        let project = self.folder.join("projects").join(&session.folder);
        // First, as without it there is no session. If it can't be deleted,
        // everything is still there.
        let transcript = project.join(format!("{id}.jsonl"));
        fs::remove_file(&transcript).map_err(Error::io(&transcript))?;
        let mut others = vec![project.join(&id)];
        // What Claude keeps elsewhere, by the same ID.
        for kind in ["file-history", "session-env", "tasks"] {
            others.push(self.folder.join(kind).join(&id));
        }
        for folder in others {
            remove(fs::remove_dir_all(&folder), &folder)?;
        }
        Ok(())
    }

    /// Whether Claude has the session open here.
    pub fn activity(&self, id: &SessionId) -> Result<Activity> {
        for path in entries(&self.folder.join("sessions"))? {
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            // Claude removes the file when it closes, perhaps just now.
            let Ok(json) = fs::read(&path) else { continue };
            let Ok(running) = serde_json::from_slice::<Running>(&json) else {
                continue;
            };
            if running.session_id == id.to_string() && is_running(running.pid) {
                return Ok(Activity::Open);
            }
        }
        Ok(Activity::Closed)
    }
}

/// What is directly inside `folder`. Nothing when it doesn't exist.
pub(crate) fn entries(folder: &Path) -> Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(Vec::new());
        }
        Err(e) => return Err(Error::io(folder)(e)),
    };
    entries
        .map(|entry| Ok(entry.map_err(Error::io(folder))?.path()))
        .collect()
}

fn session_id(transcript: &Path) -> Option<SessionId> {
    let name = transcript.file_name()?.to_str()?;
    SessionId::new(name.strip_suffix(".jsonl")?).ok()
}

fn project_path(transcript: &Path, folder: &Path) -> Result<Option<String>> {
    let Some(name) = folder.file_name().and_then(|name| name.to_str()) else {
        return Ok(None);
    };
    let file = File::open(transcript).map_err(Error::io(transcript))?;
    transcript::project_path(BufReader::new(file.take(PATH_WITHIN)), name)
}

/// `None` when the session has just been deleted.
fn describe(folder: &Path, id: SessionId) -> Result<Option<FoundSession>> {
    let files = LocalSession::new(folder, id.clone()).files()?;
    let companions = folder.join(id.to_string());
    let folder = folder.file_name().unwrap_or_default();
    let Some(transcript) = files.get(TRANSCRIPT) else {
        return Ok(None);
    };
    let about = transcript.about()?;
    Ok(Some(FoundSession {
        tool: Tool::Claude,
        id,
        folder: folder.to_string_lossy().into_owned(),
        path: None,
        title: about.title,
        automated: about.automated,
        archived: is_archived(&companions),
        empty: about.empty,
        branch: about.branch,
        modified: transcript.modified_seconds(),
        len: files.values().map(|file| file.len).sum(),
    }))
}

/// What Claude writes beside the subagent logs of a session that the user
/// archived.
#[derive(Deserialize)]
struct Archived {
    archived: bool,
}

fn is_archived(companions: &Path) -> bool {
    fs::read(companions.join("archived.json"))
        .ok()
        .and_then(|json| serde_json::from_slice::<Archived>(&json).ok())
        .is_some_and(|note| note.archived)
}

fn remove(result: io::Result<()>, path: &Path) -> Result<()> {
    match result {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(Error::io(path)(e)),
        _ => Ok(()),
    }
}

#[cfg(unix)]
fn is_running(pid: u32) -> bool {
    use rustix::{
        io::Errno,
        process::{Pid, test_kill_process},
    };

    let Some(pid) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
        return false;
    };
    // Only a process that isn't there at all counts as closed.
    test_kill_process(pid) != Err(Errno::SRCH)
}

#[cfg(windows)]
fn is_running(pid: u32) -> bool {
    use std::{os::windows::process::CommandExt as _, process::Command};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = Command::new("tasklist.exe")
        .args(["/NH", "/FO", "CSV", "/FI", &format!("PID eq {pid}")])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    // Not knowing counts as open: that only stops a pull.
    output.map_or(true, |output| {
        !output.status.success()
            || String::from_utf8_lossy(&output.stdout).contains(&format!("\"{pid}\""))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0b5e3c0e-7a51-4a55-9d3b-0f6c1f3d2a10";

    #[test]
    fn sessions_are_found_with_their_path_and_title() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("projects/-home-you-code-app");
        fs::create_dir_all(folder.join(ID)).unwrap();
        let text = "{\"cwd\":\"/home/you/code/app\"}\n{\"aiTitle\":\"Fix it\"}\n";
        fs::write(folder.join(format!("{ID}.jsonl")), text).unwrap();
        fs::write(folder.join(ID).join("extra.txt"), "12345").unwrap();
        fs::write(folder.join("notes.jsonl"), "").unwrap();

        let found = ClaudeHome::new(home.path()).sessions().unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id.to_string(), ID);
        assert_eq!(found[0].path.as_deref(), Some("/home/you/code/app"));
        assert_eq!(found[0].title.as_deref(), Some("Fix it"));
        assert_eq!(found[0].len, text.len() as u64 + 5);
    }

    #[test]
    fn only_the_session_asked_for_is_deleted() {
        const OTHER: &str = "0b5e3c0e-7a51-4a55-9d3b-0f6c1f3d2a11";
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("projects/-home-you-code-app");
        let history = home.path().join("file-history");
        for id in [ID, OTHER] {
            fs::create_dir_all(folder.join(id)).unwrap();
            fs::create_dir_all(history.join(id)).unwrap();
            fs::write(folder.join(format!("{id}.jsonl")), "{\"type\":\"mode\"}\n").unwrap();
        }
        let archived = folder.join(ID).join("archived.json");
        fs::write(archived, "{\"archived\":true}").unwrap();
        let claude = ClaudeHome::new(home.path());
        let mut found = claude.sessions().unwrap();
        found.sort_by_key(|session| session.id.clone());
        assert!(found[0].archived && !found[1].archived);
        assert!(found[0].empty);

        let session = &found[0];
        let there = || folder.join(format!("{ID}.jsonl")).exists() && folder.join(ID).exists();
        let changed = claude.delete(session, session.modified + 1);
        assert!(matches!(changed, Err(Error::LocalChanged)));
        fs::create_dir(home.path().join("sessions")).unwrap();
        let record = home.path().join("sessions/1.json");
        let json = format!("{{\"pid\":{},\"sessionId\":\"{ID}\"}}", std::process::id());
        fs::write(&record, json).unwrap();
        let open = claude.delete(session, session.modified);
        assert!(matches!(open, Err(Error::SessionOpen)));
        assert!(there());

        fs::remove_file(record).unwrap();
        claude.delete(session, session.modified).unwrap();
        assert!(!folder.join(format!("{ID}.jsonl")).exists());
        assert!(!folder.join(ID).exists() && !history.join(ID).exists());
        assert!(folder.join(OTHER).exists() && history.join(OTHER).exists());
        assert_eq!(claude.sessions().unwrap(), found[1..]);
    }

    #[test]
    fn a_session_is_open_while_its_process_runs() {
        let home = tempfile::tempdir().unwrap();
        let claude = ClaudeHome::new(home.path());
        let id = SessionId::new(ID).unwrap();
        assert_eq!(claude.activity(&id).unwrap(), Activity::Closed);

        fs::create_dir(home.path().join("sessions")).unwrap();
        let record = home.path().join("sessions/1.json");
        let write = |pid: u32| {
            let json = format!("{{\"pid\":{pid},\"sessionId\":\"{ID}\"}}");
            fs::write(&record, json).unwrap();
        };
        write(std::process::id());
        assert_eq!(claude.activity(&id).unwrap(), Activity::Open);
        // Left behind by a crash. No process has this number.
        write(i32::MAX.unsigned_abs());
        assert_eq!(claude.activity(&id).unwrap(), Activity::Closed);
    }
}
