//! Made-up Codex sessions moving between made-up hosts.

#![allow(
    clippy::unwrap_used,
    reason = "a failed unwrap is how a test fails, in its helpers too"
)]

use std::{fs, path::PathBuf};

use carryon_core::{
    Error,
    codex::CodexHome,
    path::ProjectKey,
    session::{SessionId, Tool},
    store::FolderStore,
    sync::{Activity, Comparison, SessionState, compare},
    vault::Vault,
};
use tempfile::TempDir;

const ID: &str = "0def2f6f-a8a3-7660-8118-7a4e36b843da";
const START: &str = r#"{"type":"session_meta","payload":{"id":"0def2f6f-a8a3-7660-8118-7a4e36b843da","cwd":"/a","source":"cli"}}
"#;
/// What Codex adds just for opening a session.
const OPENED: &str =
    "{\"type\":\"event_msg\",\"payload\":{\"type\":\"thread_settings_applied\"}}\n";

fn said(text: &str) -> String {
    format!(
        "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"text\":\"{text}\"}}}}\n"
    )
}

fn vault_in(dir: &TempDir) -> Vault<FolderStore> {
    Vault::open(FolderStore::new(dir.path())).unwrap()
}

struct Host(TempDir);

impl Host {
    fn new() -> Self {
        Self(TempDir::new().unwrap())
    }

    fn file(&self, id: &str) -> PathBuf {
        let name = format!("rollout-2026-01-02T03-04-05-{id}.jsonl");
        self.0.path().join("sessions/2026/01/02").join(name)
    }

    fn write(&self, text: &str) {
        fs::create_dir_all(self.file(ID).parent().unwrap()).unwrap();
        fs::write(self.file(ID), text).unwrap();
    }

    fn text(&self) -> String {
        fs::read_to_string(self.file(ID)).unwrap()
    }

    /// As Codex does once a session is a week old.
    fn compress(&self) -> PathBuf {
        let packed = zstd::bulk::compress(self.text().as_bytes(), 3).unwrap();
        let path = self.file(ID).with_extension("jsonl.zst");
        fs::write(&path, packed).unwrap();
        fs::remove_file(self.file(ID)).unwrap();
        path
    }

    fn compare<'a>(&self, vault: &'a Vault<FolderStore>) -> Comparison<'a> {
        let id = SessionId::new(ID).unwrap();
        let project = ProjectKey::new("code", "app").unwrap();
        let session = CodexHome::new(self.0.path()).session(id.clone()).unwrap();
        compare(&session, vault.session(Tool::Codex, &project, &id)).unwrap()
    }
}

#[test]
fn a_session_goes_to_the_same_place_on_another_host() {
    let dir = TempDir::new().unwrap();
    let vault = vault_in(&dir);
    let (pc, mac) = (Host::new(), Host::new());
    let first = START.to_string() + &said("one");
    pc.write(&first);
    pc.compare(&vault).push().unwrap();
    // One from before Codex would take it for Claude's.
    assert!(!dir.path().join("projects/code/app/sessions").exists());
    assert_eq!(mac.compare(&vault).state(), SessionState::OnlyInVault);
    mac.compare(&vault).pull(Activity::Closed).unwrap();
    assert_eq!(mac.text(), first);

    // Opened and closed there, and continued here.
    mac.write(&(first.clone() + OPENED));
    assert_eq!(mac.compare(&vault).state(), SessionState::UpToDate);
    let second = first + &said("two");
    pc.write(&second);
    pc.compare(&vault).push().unwrap();
    assert!(matches!(
        mac.compare(&vault).pull(Activity::Open),
        Err(Error::SessionOpen)
    ));
    mac.compare(&vault).pull(Activity::Closed).unwrap();
    assert_eq!(mac.text(), second);
}

#[test]
fn a_compressed_session_is_the_same_session() {
    let dir = TempDir::new().unwrap();
    let vault = vault_in(&dir);
    let (pc, mac) = (Host::new(), Host::new());
    let first = START.to_string() + &said("one");
    pc.write(&first);
    pc.compare(&vault).push().unwrap();
    mac.compare(&vault).pull(Activity::Closed).unwrap();
    let packed = mac.compress();
    assert_eq!(mac.compare(&vault).state(), SessionState::UpToDate);

    let second = first + &said("two");
    pc.write(&second);
    pc.compress();
    assert_eq!(pc.compare(&vault).state(), SessionState::ChangesToPush);
    pc.compare(&vault).push().unwrap();
    mac.compare(&vault).pull(Activity::Closed).unwrap();
    assert_eq!(mac.text(), second);
    assert!(!packed.exists(), "the plain one took its place");
}

#[test]
fn a_compressed_session_that_changed_is_not_replaced() {
    let dir = TempDir::new().unwrap();
    let vault = vault_in(&dir);
    let (pc, mac) = (Host::new(), Host::new());
    let first = START.to_string() + &said("one");
    pc.write(&(first.clone() + &said("two")));
    pc.compare(&vault).push().unwrap();
    mac.write(&first);
    let packed = mac.compress();
    let comparison = mac.compare(&vault);
    fs::write(&packed, "something else").unwrap();
    assert!(matches!(
        comparison.pull(Activity::Closed),
        Err(Error::LocalChanged)
    ));
    assert_eq!(fs::read_to_string(packed).unwrap(), "something else");
    assert!(!mac.file(ID).exists());
}

#[test]
fn a_conflict_never_replaces_the_copy_here() {
    let dir = TempDir::new().unwrap();
    let vault = vault_in(&dir);
    let (pc, mac) = (Host::new(), Host::new());
    let start = START.to_string() + &said("one");
    let (on_pc, on_mac) = (start.clone() + &said("pc"), start.clone() + &said("mac"));
    pc.write(&on_pc);
    pc.compare(&vault).push().unwrap();
    mac.write(&on_mac);
    assert_eq!(mac.compare(&vault).state(), SessionState::Diverged);
    assert!(matches!(
        mac.compare(&vault).use_the_vaults(Activity::Closed),
        Err(Error::WouldMix)
    ));
    assert_eq!(mac.text(), on_mac);

    let copy = mac.compare(&vault).keep_both(Activity::Closed).unwrap();
    let copy = copy.to_string();
    assert_eq!(mac.text(), on_mac);
    assert_eq!(mac.compare(&vault).state(), SessionState::UpToDate);
    let added = fs::read_to_string(mac.file(&copy)).unwrap();
    assert_eq!(added, on_pc.replace(ID, &copy));
    assert_ne!(added, on_pc, "Codex goes by the ID inside");
    let project = ProjectKey::new("code", "app").unwrap();
    let saved = vault.sessions(Tool::Codex, &project).unwrap();
    assert_eq!(saved.len(), 2, "the vault knows which project it is for");
}

#[test]
fn a_fork_is_not_saved_without_what_it_was_forked_from() {
    let dir = TempDir::new().unwrap();
    let vault = vault_in(&dir);
    let pc = Host::new();
    pc.write(&START.replace("\"cwd\"", "\"history_base\":{},\"cwd\""));
    assert!(matches!(pc.compare(&vault).push(), Err(Error::Fork)));
    assert_eq!(vault.projects().unwrap(), []);
}

#[test]
fn a_vault_cannot_choose_where_a_session_goes() {
    let dir = TempDir::new().unwrap();
    let vault = vault_in(&dir);
    let (pc, mac) = (Host::new(), Host::new());
    pc.write(START);
    pc.compare(&vault).push().unwrap();
    let revision = dir
        .path()
        .join("projects/code/app/codex")
        .join(ID)
        .join("revisions/00000001.json");
    let json = fs::read_to_string(&revision).unwrap();
    assert!(json.contains("2026/01/02/rollout"));
    fs::write(&revision, json.replace("2026/01/02", "../../..")).unwrap();
    assert!(matches!(
        mac.compare(&vault).pull(Activity::Closed),
        Err(Error::BadVault(_))
    ));
}

#[test]
fn a_host_without_codex_says_so() {
    let nowhere = Host::new().0.path().join("codex");
    let session = CodexHome::new(nowhere).session(SessionId::new(ID).unwrap());
    assert!(matches!(session, Err(Error::NoCodex)));
}
