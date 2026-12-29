//! The jobs themselves.

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use carryon_core::{
    Error, Result,
    claude::ClaudeHome,
    codex::CodexHome,
    path::{PathStyle, ProjectKey, Roots, claude_folder},
    session::{FoundSession, LocalSession, SessionId, Tool},
    store::{FolderStore, Store},
    sync::{Activity, Comparison, Progress, SessionState, compare},
    vault::Vault,
};

use crate::{
    frame,
    protocol::{Answer, Job, Listed, Message, OtherBranch, Place, Target, Task},
    remote_store::{RemoteStore, answer},
};

/// Where each program keeps its sessions.
pub struct Homes {
    pub claude: ClaudeHome,
    pub codex: CodexHome,
}

impl Homes {
    /// Those of this user.
    pub fn find() -> Option<Self> {
        Some(Self {
            claude: ClaudeHome::find()?,
            codex: CodexHome::find()?,
        })
    }

    fn activity(&self, target: &Target) -> Result<Activity> {
        match target.tool {
            Tool::Claude => self.claude.activity(&target.session),
            Tool::Codex => self.codex.activity(&target.session),
        }
    }

    /// The session `id` of the project at `path`.
    fn session(&self, tool: Tool, path: &str, id: &SessionId) -> Result<LocalSession> {
        match tool {
            Tool::Claude => self.claude.session(path, id.clone()),
            Tool::Codex => self.codex.session(id.clone()),
        }
    }
}

/// The name of the one root there is for now.
const CODE: &str = "code";

/// Does the job the app asks for on `input`.
pub fn serve(mut input: impl Read, mut output: impl Write) -> io::Result<()> {
    match frame::read(&mut input)? {
        None => Ok(()),
        Some((Job::Vault { folder }, _)) => {
            let store = FolderStore::new(expand(&folder));
            while let Some((Message::Store(request), body)) = frame::read(&mut input)? {
                let (reply, body) = answer(&store, &request, &body);
                frame::write(&mut output, &reply, &body)?;
            }
            Ok(())
        }
        Some((
            Job::Work {
                code,
                task,
                progress: wanted,
            },
            _,
        )) => {
            let store = RemoteStore::new(input, output);
            // If the app has gone, the next request to the vault finds out.
            let progress = |done, total| {
                if wanted {
                    let _ = store.tell(&Message::Progress { done, total });
                }
            };
            let result = match Homes::find() {
                Some(homes) => {
                    run(&homes, &code, &task, &store, &progress).map_err(|e| e.to_string())
                }
                None => Err("this user has no home folder".into()),
            };
            store.tell(&result.map_or_else(Message::Failed, Message::Done))
        }
    }
}

/// Replaces a leading `~` with the home folder.
pub fn expand(path: &str) -> PathBuf {
    match (path.strip_prefix('~'), env::home_dir()) {
        (Some(""), Some(home)) => home,
        (Some(rest), Some(home)) if rest.starts_with(['/', '\\']) => home.join(&rest[1..]),
        _ => path.into(),
    }
}

/// Does `task` for the sessions in `homes`, with the vault in `store`.
pub fn run(
    homes: &Homes,
    code: &str,
    task: &Task,
    store: &dyn Store,
    progress: Progress<'_>,
) -> Result<Answer> {
    let host = Host {
        homes,
        roots: Roots {
            style: PathStyle::HERE,
            roots: vec![(CODE.into(), expand(code).display().to_string())],
        },
        vault: Vault::open(store)?,
        progress,
    };
    match task {
        Task::List => host.list().map(Answer::Sessions),
        Task::Push(target) => {
            host.compare(target)?.push()?;
            Ok(Answer::Synced)
        }
        Task::UseThisHosts(target) => {
            host.compare(target)?.use_this_hosts()?;
            Ok(Answer::Synced)
        }
        Task::SetAside(target) => {
            host.compare(target)?.set_aside()?;
            Ok(Answer::Synced)
        }
        Task::Pull(target) => {
            let activity = host.homes.activity(target)?;
            host.compare(target)?.pull(activity)?;
            Ok(Answer::Synced)
        }
        Task::UseTheVaults(target) => {
            let activity = host.homes.activity(target)?;
            host.compare(target)?.use_the_vaults(activity)?;
            Ok(Answer::Synced)
        }
        Task::Look(project) => {
            let path = host.roots.path_of(project);
            let path = path.unwrap_or_else(|| project.to_string());
            let exists = Path::new(&path).is_dir();
            Ok(Answer::Place(Place {
                branch: exists.then(|| host.branch(&path)).flatten().flatten(),
                path,
                exists,
            }))
        }
        Task::Delete {
            session,
            project,
            modified,
        } => {
            host.delete(session, project.as_ref(), *modified)?;
            Ok(Answer::Deleted)
        }
        Task::KeepBoth(target) => {
            let activity = host.homes.activity(target)?;
            let copy = host.compare(target)?.keep_both(activity)?;
            Ok(Answer::KeptBoth(copy))
        }
    }
}

/// What is in the vault.
type Saved = BTreeMap<(Tool, ProjectKey), BTreeSet<SessionId>>;

struct Host<'a> {
    homes: &'a Homes,
    roots: Roots,
    vault: Vault<&'a dyn Store>,
    progress: Progress<'a>,
}

impl Host<'_> {
    fn compare(&self, target: &Target) -> Result<Comparison<'_>> {
        let saved = self
            .vault
            .session(target.tool, &target.project, &target.session);
        let path = self.roots.path_of(&target.project);
        let path = path.unwrap_or_else(|| target.project.to_string());
        // Neither program could continue a session whose project isn't here.
        if !Path::new(&path).is_dir() {
            let (_, revision) = saved.current()?;
            return Err(Error::NoProjectFolder {
                path,
                in_git: revision.in_git(),
            });
        }
        let local = self.homes.session(target.tool, &path, &target.session)?;
        Ok(compare(&local, saved)?
            .in_git(self.in_git(&path))
            .reporting(self.progress))
    }

    /// Whether the project at `path`, or a folder above it in the code folder,
    /// is a Git repository.
    fn in_git(&self, path: &str) -> bool {
        self.repository(path).is_some()
    }

    /// The `.git` that the project at `path` belongs to.
    fn repository(&self, path: &str) -> Option<PathBuf> {
        Path::new(path)
            .ancestors()
            .take_while(|folder| {
                let folder = folder.to_str().unwrap_or_default();
                self.roots.project_at(folder).is_some()
            })
            .map(|folder| folder.join(".git"))
            .find(|git| {
                // A file in a worktree or submodule. Other tools can leave a
                // folder with no repository in it.
                git.is_file() || git.join("HEAD").exists()
            })
    }

    /// The branch the project at `path` is on, or `Some(None)` when a commit is
    /// checked out instead. `None` when it isn't a Git project.
    #[allow(
        clippy::option_option,
        reason = "on no branch and not in Git are different answers"
    )]
    fn branch(&self, path: &str) -> Option<Option<String>> {
        let git = self.repository(path)?;
        let folder = if git.is_file() {
            // A worktree's says where the real one is.
            let text = fs::read_to_string(&git).ok()?;
            git.parent()?.join(text.strip_prefix("gitdir:")?.trim())
        } else {
            git
        };
        let head = fs::read_to_string(folder.join("HEAD")).ok()?;
        Some(head.trim().strip_prefix("ref: refs/heads/").map(Into::into))
    }

    /// Set when the project at `path` is on another branch than `session`.
    fn other_branch(&self, path: &str, session: Option<&str>) -> Option<OtherBranch> {
        let session = session?;
        let here = self.branch(path)?;
        (here.as_deref() != Some(session)).then(|| OtherBranch {
            session: session.into(),
            here,
        })
    }

    /// Where a session's project is, when its transcript doesn't say. One that
    /// was pulled mentions only other hosts' paths until it is continued here.
    fn path_from_vault(&self, found: &FoundSession, saved: &Saved) -> Option<String> {
        saved
            .iter()
            .filter(|((tool, _), ids)| *tool == found.tool && ids.contains(&found.id))
            .filter_map(|((_, project), _)| self.roots.path_of(project))
            .find(|path| {
                found.tool == Tool::Codex
                    || claude_folder(path).is_ok_and(|name| name == found.folder)
            })
    }

    /// Where a session's project is here. Claude keeps sessions by project.
    /// One of Codex's can be used in several folders, so once it is saved for
    /// one project it stays with that one, on every host.
    fn path_of(&self, found: &FoundSession, saved: &Saved) -> Option<String> {
        let from_vault = || self.path_from_vault(found, saved);
        match found.tool {
            Tool::Claude => found.path.clone().or_else(from_vault),
            Tool::Codex => from_vault().or_else(|| found.path.clone()),
        }
    }

    fn saved(&self) -> Result<Saved> {
        let mut saved = Saved::new();
        for project in self.vault.projects()? {
            for tool in [Tool::Claude, Tool::Codex] {
                let sessions = self.vault.sessions(tool, &project)?;
                saved.insert((tool, project.clone()), sessions.into_iter().collect());
            }
        }
        Ok(saved)
    }

    /// Deletes the session that was listed as this one.
    fn delete(&self, id: &SessionId, project: Option<&ProjectKey>, modified: u64) -> Result<()> {
        let saved = self.saved()?;
        let sessions = self.homes.claude.sessions()?;
        let session = sessions
            .iter()
            .filter(|found| found.id == *id)
            .find(|found| {
                let path = self.path_of(found, &saved);
                path.and_then(|path| self.roots.project_at(&path)).as_ref() == project
            });
        let session = session.ok_or_else(|| Error::NoSession(id.to_string()))?;
        self.homes.claude.delete(session, modified)
    }

    fn list(&self) -> Result<Vec<Listed>> {
        let mut saved = self.saved()?;
        let mut listed = Vec::new();
        let mut all = self.homes.claude.sessions()?;
        all.extend(self.homes.codex.sessions()?);
        for found in all {
            let path = self.path_of(&found, &saved);
            let project = path.as_ref().and_then(|path| self.roots.project_at(path));
            let mut state = SessionState::OnlyHere;
            let mut branch = found.branch.clone();
            let mut title = found.title;
            let mut apart = None;
            let mut saved_too = false;
            // Only a session that is in both places takes reading to compare.
            if let Some(project) = &project
                && let Some(ids) = saved.get_mut(&(found.tool, project.clone()))
                && ids.remove(&found.id)
            {
                let path = path.as_deref().unwrap_or_default();
                let local = self.homes.session(found.tool, path, &found.id)?;
                let comparison =
                    compare(&local, self.vault.session(found.tool, project, &found.id))?;
                state = comparison.state();
                apart = comparison.apart()?;
                if let Some(name) = comparison.name_in_vault() {
                    title = Some(name.into());
                }
                saved_too = true;
                if matches!(
                    state,
                    SessionState::UpdateAvailable | SessionState::Diverged
                ) {
                    branch = comparison.saved().branch().map(Into::into);
                }
            }
            // The folder may have been deleted since.
            let folder = path.as_deref().filter(|path| Path::new(path).is_dir());
            let in_git = folder.map(|path| self.in_git(path));
            let other_branch = folder
                .filter(|_| saved_too)
                .and_then(|path| self.other_branch(path, branch.as_deref()));
            listed.push(Listed {
                tool: found.tool,
                id: found.id,
                project,
                path,
                title,
                modified: found.modified,
                size: found.len,
                in_git,
                automated: found.automated,
                archived: found.archived,
                empty: found.empty,
                branch,
                other_branch,
                apart,
                state,
            });
        }
        for ((tool, project), ids) in saved {
            let here = |project| {
                let path = self.roots.path_of(project)?;
                Path::new(&path).is_dir().then(|| self.in_git(&path))
            };
            for id in ids {
                let (number, revision) = self.vault.session(tool, &project, &id).current()?;
                // Its first push was interrupted, so there is nothing to have.
                if number == 0 {
                    continue;
                }
                listed.push(Listed {
                    tool,
                    id,
                    project: Some(project.clone()),
                    path: None,
                    title: revision.title().map(Into::into),
                    modified: revision.modified(),
                    size: revision.size(),
                    in_git: here(&project).or(revision.in_git()),
                    automated: false,
                    archived: false,
                    empty: false,
                    branch: revision.branch().map(Into::into),
                    other_branch: self
                        .roots
                        .path_of(&project)
                        .filter(|path| Path::new(path).is_dir())
                        .and_then(|path| self.other_branch(&path, revision.branch())),
                    apart: None,
                    state: SessionState::OnlyInVault,
                });
            }
        }
        Ok(listed)
    }
}
