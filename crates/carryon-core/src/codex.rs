//! Codex's own folder on a host: which sessions are there, and which are open.
//!
//! Codex files a session by the day it started, and compresses it once it is a
//! week old. Its project is only named inside.

use std::{
    collections::HashMap,
    env,
    fs::{self, File, TryLockError},
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
};

use serde::Deserialize;

use crate::{
    Error, Result,
    claude::entries,
    rollout,
    session::{FoundSession, LocalSession, Rollout, SessionId, Tool},
    sync::Activity,
};

#[derive(Debug, Clone)]
pub struct CodexHome {
    folder: PathBuf,
}

/// A line of the file where Codex keeps the names of sessions.
#[derive(Deserialize)]
struct Name {
    id: String,
    thread_name: String,
}

impl CodexHome {
    /// The folder Codex uses for this user.
    pub fn find() -> Option<Self> {
        let folder = match env::var_os("CODEX_HOME") {
            Some(folder) => folder.into(),
            None => env::home_dir()?.join(".codex"),
        };
        Some(Self::new(folder))
    }

    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
        }
    }

    /// The session `id`. It may not exist yet.
    pub fn session(&self, id: SessionId) -> Result<LocalSession> {
        if !self.folder.is_dir() {
            return Err(Error::NoCodex);
        }
        let is_it = |path: &PathBuf| rollout::id_of(path).as_ref() == Some(&id);
        let archived = entries(&self.folder.join("archived_sessions"))?;
        if archived.iter().any(is_it) {
            return Err(Error::Archived);
        }
        let file = self.rollouts()?.remove(&id);
        let title = self.names().remove(&id.to_string());
        Ok(LocalSession::codex(
            Rollout {
                sessions: self.folder.join("sessions"),
                file,
                title,
            },
            id,
        ))
    }

    /// Every session someone started here, in no particular order. Those that
    /// Codex started for another session are left out, and so is any that
    /// can't be read: the format is Codex's own, and may change.
    pub fn sessions(&self) -> Result<Vec<FoundSession>> {
        let mut names = self.names();
        let mut found = Vec::new();
        for (id, path) in self.rollouts()? {
            let Ok(Some(about)) = rollout::about(&path) else {
                continue;
            };
            let Ok(modified) = fs::metadata(&path).and_then(|meta| meta.modified()) else {
                continue;
            };
            found.push(FoundSession {
                tool: Tool::Codex,
                title: names.remove(&id.to_string()).or(about.prompt),
                id,
                folder: String::new(),
                path: about.cwd,
                automated: about.automated,
                archived: false,
                empty: false,
                branch: None,
                modified: crate::session::seconds(modified),
                len: about.len,
            });
        }
        Ok(found)
    }

    /// Whether Codex has the session open here. It holds a lock while it does,
    /// so a file left behind by a crash doesn't count.
    pub fn activity(&self, id: &SessionId) -> Result<Activity> {
        let path = self
            .folder
            .join("thread-writer-locks")
            .join(format!("{id}.lock"));
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Activity::Closed),
            Err(e) => return Err(Error::io(path)(e)),
        };
        // Closing the file lets go of it again.
        match file.try_lock() {
            Ok(()) => Ok(Activity::Closed),
            Err(TryLockError::WouldBlock) => Ok(Activity::Open),
            Err(TryLockError::Error(e)) => Err(Error::io(path)(e)),
        }
    }

    /// The file of each session. While Codex compresses one there are two, and
    /// the one it isn't finished with is the plain one.
    fn rollouts(&self) -> Result<HashMap<SessionId, PathBuf>> {
        let mut found: HashMap<SessionId, PathBuf> = HashMap::new();
        for year in entries(&self.folder.join("sessions"))? {
            for month in entries(&year)? {
                for day in entries(&month)? {
                    for path in entries(&day)? {
                        let Some(id) = rollout::id_of(&path) else {
                            continue;
                        };
                        if !rollout::is_compressed(&path) || !found.contains_key(&id) {
                            found.insert(id, path);
                        }
                    }
                }
            }
        }
        Ok(found)
    }

    /// What sessions are called, by ID. The last line about one counts.
    fn names(&self) -> HashMap<String, String> {
        let path: &Path = &self.folder.join("session_index.jsonl");
        let Ok(file) = File::open(path) else {
            return HashMap::new();
        };
        BufReader::new(file)
            .split(b'\n')
            .map_while(std::result::Result::ok)
            .filter_map(|line| serde_json::from_slice::<Name>(&line).ok())
            .filter(|name| !name.thread_name.trim().is_empty())
            .map(|name| (name.id, name.thread_name))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0b5e3c0e-7a51-7a55-9d3b-0f6c1f3d2a10";

    fn home_with(name: &str, content: &[u8]) -> (tempfile::TempDir, CodexHome) {
        let home = tempfile::tempdir().unwrap();
        let day = home.path().join("sessions/2026/01/02");
        fs::create_dir_all(&day).unwrap();
        fs::write(day.join(name), content).unwrap();
        let codex = CodexHome::new(home.path());
        (home, codex)
    }

    #[test]
    fn a_compressed_session_is_found_with_its_latest_folder() {
        let text = concat!(
            r#"{"type":"session_meta","payload":{"cwd":"/home/you/code/app","source":"cli"}}"#,
            "\n",
            r#"{"type":"turn_context","payload":{"cwd":"D:\\code\\app"}}"#,
            "\n",
        );
        let packed = zstd::bulk::compress(text.as_bytes(), 3).unwrap();
        let name = format!("rollout-2026-01-02T03-04-05-{ID}.jsonl.zst");
        let (home, codex) = home_with(&name, &packed);
        let index = format!(
            "{{\"id\":\"{ID}\",\"thread_name\":\"Old\"}}\n{{\"id\":\"{ID}\",\"thread_name\":\"New\"}}\n"
        );
        fs::write(home.path().join("session_index.jsonl"), index).unwrap();

        let found = codex.sessions().unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id.to_string(), ID);
        assert_eq!(found[0].path.as_deref(), Some(r"D:\code\app"));
        assert_eq!(found[0].title.as_deref(), Some("New"));
        assert_eq!(found[0].len, text.len() as u64);
    }

    #[test]
    fn a_damaged_session_does_not_hide_the_others() {
        let name = format!("rollout-2026-01-02T03-04-05-{ID}.jsonl.zst");
        let (home, codex) = home_with(&name, b"not zstd");
        let other = ID.replace("0b5e", "1b5e");
        let good = format!("rollout-2026-01-02T03-04-06-{other}.jsonl");
        let meta = r#"{"type":"session_meta","payload":{"cwd":"/a","source":"cli"}}"#;
        fs::write(home.path().join("sessions/2026/01/02").join(good), meta).unwrap();
        let found = codex.sessions().unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id.to_string(), other);
    }

    #[test]
    fn a_session_is_open_while_its_lock_is_held() {
        let home = tempfile::tempdir().unwrap();
        let codex = CodexHome::new(home.path());
        let id = SessionId::new(ID).unwrap();
        assert_eq!(codex.activity(&id).unwrap(), Activity::Closed);

        let locks = home.path().join("thread-writer-locks");
        fs::create_dir(&locks).unwrap();
        let lock = File::create(locks.join(format!("{ID}.lock"))).unwrap();
        assert_eq!(codex.activity(&id).unwrap(), Activity::Closed);
        lock.lock().unwrap();
        assert_eq!(codex.activity(&id).unwrap(), Activity::Open);
        drop(lock);
        assert_eq!(codex.activity(&id).unwrap(), Activity::Closed);
    }

    #[test]
    fn an_archived_session_is_left_alone() {
        let home = tempfile::tempdir().unwrap();
        let archived = home.path().join("archived_sessions");
        fs::create_dir(&archived).unwrap();
        let name = format!("rollout-2026-01-02T03-04-05-{ID}.jsonl");
        fs::write(archived.join(name), "{}\n").unwrap();
        let codex = CodexHome::new(home.path());
        assert!(matches!(
            codex.session(SessionId::new(ID).unwrap()),
            Err(Error::Archived)
        ));
    }
}
