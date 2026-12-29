//! What the app and a helper say to each other. Each message is one
//! [`crate::frame`]; file content travels beside it as plain bytes.

use carryon_core::{
    path::ProjectKey,
    session::{SessionId, Tool},
    sync::{Apart, SessionState},
};
use serde::{Deserialize, Serialize};

/// Goes up when the messages change, so the app can tell that a host's helper
/// is too old or too new for it.
pub const PROTOCOL: u32 = 3;

/// Goes up when the helper works differently, so the app can tell that a host
/// has an older one that is worth updating. Comparing the files wouldn't do:
/// they differ between machines that built them from the same source.
/// `tests/build.rs` notices when this may have been forgotten.
pub const BUILD: u32 = 7;

/// Part of what a helper prints when the app speaks another protocol. Every
/// version has to print it, for the app to recognize.
pub const OTHER_VERSION: &str = "another version of Carryon";

/// Carryon's version, which the app and its helper share.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The app's first message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Job {
    /// Answer [`StoreRequest`]s for the vault in this folder until the input
    /// ends.
    Vault { folder: String },
    Work {
        /// This host's code folder. `~` means the home folder.
        code: String,
        task: Task,
        /// Whether the app understands [`Message::Progress`].
        #[serde(default)]
        progress: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Task {
    /// Every session here and in the vault.
    List,
    Push(Target),
    Pull(Target),
    /// Settle a diverged session.
    UseThisHosts(Target),
    UseTheVaults(Target),
    KeepBoth(Target),
    /// Settle it by keeping this host's copy in the vault, beside the current
    /// one. Helpers before build 7 don't know it.
    SetAside(Target),
    /// What pulling a session of this project here would find. Helpers before
    /// build 2 don't know it.
    Look(ProjectKey),
    /// Delete one of Claude Code's sessions here. The vault's copy stays.
    /// Helpers before build 6 don't know it.
    Delete {
        session: SessionId,
        /// As it was listed. The same session can be here for two projects.
        project: Option<ProjectKey>,
        /// As it was listed, so one that has changed since isn't deleted.
        modified: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    /// Older helpers don't look at it. They find nothing for a Codex session,
    /// as its vault folder is another one.
    #[serde(default)]
    pub tool: Tool,
    pub project: ProjectKey,
    pub session: SessionId,
}

/// What a helper sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// It needs this from the vault. The app sends back a [`StoreReply`].
    Store(StoreRequest),
    /// How many bytes are copied. Needs no answer.
    Progress {
        done: u64,
        total: u64,
    },
    Done(Answer),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    Sessions(Vec<Listed>),
    Synced,
    Deleted,
    /// The new session this host's copy became.
    KeptBoth(SessionId),
    Place(Place),
}

/// A project's folder on a host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub path: String,
    pub exists: bool,
    /// The Git branch it is on. `None` when it is on none, or isn't a Git
    /// project.
    pub branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listed {
    /// Older helpers don't say. They only know Claude Code.
    #[serde(default)]
    pub tool: Tool,
    pub id: SessionId,
    /// `None` when it is outside the code folder, so it can't sync.
    pub project: Option<ProjectKey>,
    /// The project's folder here. `None` when the session is only in the vault,
    /// or doesn't say.
    pub path: Option<String>,
    pub title: Option<String>,
    /// When the transcript last changed, in seconds since 1970.
    pub modified: u64,
    /// In bytes.
    pub size: u64,
    /// Whether the project is in a Git repository: here, or where it was
    /// pushed from when it isn't here. `None` when that isn't known.
    pub in_git: Option<bool>,
    /// Whether nobody opened it here, only `claude -p` or `codex exec`. Older
    /// helpers don't say.
    #[serde(default)]
    pub automated: bool,
    /// Whether the user archived it in Claude here. Older helpers don't say.
    #[serde(default)]
    pub archived: bool,
    /// Whether nothing was said in it. Older helpers don't say.
    #[serde(default)]
    pub empty: bool,
    /// The Git branch the session was last on. Older helpers don't say.
    #[serde(default)]
    pub branch: Option<String>,
    /// Set when the session was on another Git branch than its project is on
    /// here. Only for one that is in the vault. Older helpers don't say.
    #[serde(default)]
    pub other_branch: Option<OtherBranch>,
    /// Set when the session diverged. Older helpers don't say.
    #[serde(default)]
    pub apart: Option<Apart>,
    pub state: SessionState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OtherBranch {
    pub session: String,
    /// `None` when a commit is checked out instead of a branch.
    pub here: Option<String>,
}

/// The same operations as [`carryon_core::store::Store`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StoreRequest {
    Read(String),
    Contains(String),
    /// The content comes with it.
    Create(String),
    List(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StoreReply {
    /// The content comes with it.
    Content,
    Nothing,
    /// Whether it is there, or was created.
    Is(bool),
    Names(Vec<String>),
    Failed(String),
}
