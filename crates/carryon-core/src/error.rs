use std::{io, path::PathBuf};

use crate::sync::SessionState;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("the vault holds something Carryon can't read: {0}")]
    BadVault(String),
    #[error("this vault needs a newer Carryon (format {found}, this one reads {supported})")]
    NewerVault { found: u32, supported: u32 },
    #[error("another machine pushed this session first; compare again")]
    VaultChanged,
    #[error("the session changed on this host while it was being read; compare again")]
    LocalChanged,
    #[error("the session is open there; close it first")]
    SessionOpen,
    #[error("can't do that while the session is {0:?}")]
    WrongState(SessionState),
    #[error("{path} doesn't exist there. {}", folder_advice(*.in_git))]
    NoProjectFolder { path: String, in_git: Option<bool> },
    #[error("the vault can't be used: {0}")]
    VaultUnavailable(String),
    #[error("Codex hasn't been used there yet. Install it and sign in first")]
    NoCodex,
    #[error("the session is archived in Codex there; unarchive it first")]
    Archived,
    #[error(
        "it is a fork, and Codex keeps the start of it in the session it was forked from, \
         so Carryon can't save it yet"
    )]
    Fork,
    #[error("Codex would mix the two copies up. Choose another way to settle it")]
    WouldMix,
    #[error("not a valid {what}: {value}")]
    Invalid { what: &'static str, value: String },
    #[error("this session is neither here nor in the vault: {0}")]
    NoSession(String),
    #[error("a session with this ID already exists here: {0}")]
    SessionExists(String),
}

impl Error {
    pub(crate) fn io(path: impl Into<PathBuf>) -> impl FnOnce(io::Error) -> Self {
        let path = path.into();
        move |source| Self::Io { path, source }
    }
}

/// How to get a project's folder. Carryon doesn't make one: Claude or Codex
/// would carry on in it without the project's files.
fn folder_advice(in_git: Option<bool>) -> &'static str {
    match in_git {
        Some(true) => "It's a Git project, so clone it there first",
        Some(false) => "It isn't a Git project, so create or copy the folder there first",
        None => "Clone, copy or create the project there first",
    }
}
