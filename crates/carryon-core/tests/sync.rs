//! Made-up sessions moving between made-up hosts.

#![allow(
    clippy::unwrap_used,
    reason = "a failed unwrap is how a test fails, in its helpers too"
)]

use std::{cell::Cell, fs, io, path::PathBuf};

use carryon_core::{
    Error, Result,
    path::ProjectKey,
    session::{LocalSession, SessionId, Tool},
    store::{FolderStore, Store},
    sync::{Activity, Comparison, SessionState, compare},
    vault::Vault,
};
use tempfile::TempDir;

const ID: &str = "0def2f6f-a8a3-4660-8118-7a4e36b843da";

fn id() -> SessionId {
    SessionId::new(ID).unwrap()
}

fn project() -> ProjectKey {
    ProjectKey::new("code", "app").unwrap()
}

struct Host {
    dir: TempDir,
}

impl Host {
    fn new() -> Self {
        Self {
            dir: TempDir::new().unwrap(),
        }
    }

    fn session(&self) -> LocalSession {
        LocalSession::new(self.dir.path(), id())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap()
    }

    fn say(&self, text: &str) {
        let path = self.path(&format!("{ID}.jsonl"));
        let old = fs::read_to_string(&path).unwrap_or_default();
        fs::write(path, old + text).unwrap();
    }

    fn transcript(&self) -> String {
        fs::read_to_string(self.path(&format!("{ID}.jsonl"))).unwrap()
    }

    fn compare<'a, S: Store>(&self, vault: &'a Vault<S>) -> Comparison<'a> {
        compare(
            &self.session(),
            vault.session(Tool::Claude, &project(), &id()),
        )
        .unwrap()
    }

    fn state<S: Store>(&self, vault: &Vault<S>) -> SessionState {
        self.compare(vault).state()
    }

    fn push<S: Store>(&self, vault: &Vault<S>) {
        self.compare(vault).push().unwrap();
    }

    fn pull<S: Store>(&self, vault: &Vault<S>) {
        self.compare(vault).pull(Activity::Closed).unwrap();
    }
}

struct Setup {
    dir: TempDir,
    vault: Vault<FolderStore>,
    wsl: Host,
    mac: Host,
}

fn setup() -> Setup {
    let dir = TempDir::new().unwrap();
    let vault = Vault::open(FolderStore::new(dir.path())).unwrap();
    Setup {
        dir,
        vault,
        wsl: Host::new(),
        mac: Host::new(),
    }
}

/// Both hosts have `start`, then each adds its own line.
fn diverged() -> Setup {
    let s = setup();
    s.wsl.say("start\n");
    s.wsl.push(&s.vault);
    s.mac.pull(&s.vault);
    s.wsl.say("wsl\n");
    s.wsl.push(&s.vault);
    s.mac.say("mac\n");
    assert_eq!(s.mac.state(&s.vault), SessionState::Diverged);
    s
}

#[test]
fn a_session_goes_to_another_host_and_back() {
    let s = setup();
    s.wsl.say("one\n");
    s.wsl
        .write(&format!("{ID}/subagents/agent-a.jsonl"), "sub\n");
    assert_eq!(s.wsl.state(&s.vault), SessionState::OnlyHere);
    s.wsl.push(&s.vault);
    assert_eq!(s.wsl.state(&s.vault), SessionState::UpToDate);

    assert_eq!(s.mac.state(&s.vault), SessionState::OnlyInVault);
    s.mac.pull(&s.vault);
    assert_eq!(s.mac.transcript(), "one\n");
    assert_eq!(
        s.mac.read(&format!("{ID}/subagents/agent-a.jsonl")),
        "sub\n"
    );

    s.mac.say("two\n");
    assert_eq!(s.mac.state(&s.vault), SessionState::ChangesToPush);
    s.mac.push(&s.vault);
    assert_eq!(s.wsl.state(&s.vault), SessionState::UpdateAvailable);
    s.wsl.pull(&s.vault);
    assert_eq!(s.wsl.transcript(), "one\ntwo\n");
    assert_eq!(s.wsl.state(&s.vault), SessionState::UpToDate);
    assert_eq!(s.vault.sessions(Tool::Claude, &project()).unwrap(), [id()]);
}

#[test]
fn a_large_session_only_sends_what_is_new() {
    let s = setup();
    let line = format!("{}\n", "x".repeat(999));
    let big = (0..20_000).fold(String::new(), |big, i| big + &i.to_string() + &line);
    s.wsl.say(&big);
    s.wsl.push(&s.vault);
    s.mac.pull(&s.vault);
    assert_eq!(s.mac.transcript(), big);

    let pieces = s
        .dir
        .path()
        .join(format!("projects/code/app/sessions/{ID}/pieces"));
    let count = || fs::read_dir(&pieces).unwrap().count();
    let before = count();
    assert!(before >= 3, "spans several pieces");
    s.wsl.say("more\n");
    s.wsl.push(&s.vault);
    assert_eq!(count(), before + 1);
    assert_eq!(s.mac.state(&s.vault), SessionState::UpdateAvailable);
    s.mac.pull(&s.vault);
    assert_eq!(s.mac.transcript(), big + "more\n");
}

#[test]
fn a_half_written_line_waits() {
    let s = setup();
    s.wsl.say("one\n{\"half");
    s.wsl.push(&s.vault);
    assert_eq!(s.wsl.state(&s.vault), SessionState::UpToDate);
    s.mac.pull(&s.vault);
    assert_eq!(s.mac.transcript(), "one\n");
    s.wsl.say("\"}\n");
    assert_eq!(s.wsl.state(&s.vault), SessionState::ChangesToPush);
    s.wsl.push(&s.vault);

    // A pull would drop this line, so it is a conflict, not an update.
    s.mac.say("lost?");
    assert_eq!(s.mac.state(&s.vault), SessionState::Diverged);
}

#[test]
fn a_diverged_session_is_never_overwritten_unasked() {
    let s = diverged();
    assert!(matches!(
        s.mac.compare(&s.vault).push(),
        Err(Error::WrongState(SessionState::Diverged))
    ));
    assert!(matches!(
        s.mac.compare(&s.vault).pull(Activity::Closed),
        Err(Error::WrongState(SessionState::Diverged))
    ));
    assert_eq!(s.mac.transcript(), "start\nmac\n");
}

#[test]
fn a_rewritten_transcript_is_diverged() {
    let s = setup();
    s.wsl.say("one\ntwo\n");
    s.wsl.push(&s.vault);
    fs::write(s.wsl.path(&format!("{ID}.jsonl")), "ONE\ntwo\nthree\n").unwrap();
    assert_eq!(s.wsl.state(&s.vault), SessionState::Diverged);
}

const OPENED: &str = "{\"type\":\"cost-state\",\"totalDuration\":1}\n";
const OPENED_LATER: &str = "{\"type\":\"cost-state\",\"totalDuration\":22}\n";

#[test]
fn only_opening_a_session_changes_nothing() {
    let s = setup();
    s.wsl.say("one\n");
    s.wsl.push(&s.vault);
    s.mac.pull(&s.vault);
    s.mac.say(OPENED);
    assert_eq!(s.mac.state(&s.vault), SessionState::UpToDate);

    // Continued on the other host meanwhile: an update, not a conflict.
    s.wsl.say(OPENED_LATER);
    s.wsl.say("two\n");
    s.wsl.push(&s.vault);
    assert_eq!(s.mac.state(&s.vault), SessionState::UpdateAvailable);
    s.mac.pull(&s.vault);
    assert_eq!(s.mac.transcript(), s.wsl.transcript());
    let session = s.vault.session(Tool::Claude, &project(), &id());
    assert_eq!(session.saved().unwrap().len(), 1, "nothing is thrown away");
}

#[test]
fn work_here_wins_over_opening_elsewhere() {
    let s = setup();
    s.wsl.say("one\n");
    s.wsl.push(&s.vault);
    s.mac.pull(&s.vault);
    // The vault gets both, as an older Carryon would have pushed them.
    s.wsl.say("two\n");
    s.wsl.say(OPENED);
    s.wsl.push(&s.vault);
    s.mac.say("two\n");
    assert_eq!(s.mac.state(&s.vault), SessionState::UpToDate);
    s.mac.say(OPENED_LATER);
    s.mac.say("three\n");
    assert_eq!(s.mac.state(&s.vault), SessionState::ChangesToPush);
    s.mac.push(&s.vault);
    assert_eq!(s.mac.state(&s.vault), SessionState::UpToDate);
    assert_eq!(s.wsl.state(&s.vault), SessionState::UpdateAvailable);
    s.wsl.pull(&s.vault);
    assert_eq!(s.wsl.transcript(), s.mac.transcript());
}

#[test]
fn both_talking_is_still_a_conflict() {
    let s = diverged();
    s.mac.say(OPENED);
    assert_eq!(s.mac.state(&s.vault), SessionState::Diverged);
}

#[test]
fn keeping_both_makes_a_second_session() {
    let s = diverged();
    let copy = s.mac.compare(&s.vault).keep_both(Activity::Closed).unwrap();
    assert_eq!(s.mac.read(&format!("{copy}.jsonl")), "start\nmac\n");
    assert_eq!(s.mac.transcript(), "start\nwsl\n");
    assert_eq!(s.mac.state(&s.vault), SessionState::UpToDate);
}

#[test]
fn the_side_not_chosen_can_be_found_again() {
    let s = diverged();
    s.mac
        .compare(&s.vault)
        .use_the_vaults(Activity::Closed)
        .unwrap();
    assert_eq!(s.mac.transcript(), "start\nwsl\n");
    let session = s.vault.session(Tool::Claude, &project(), &id());
    let saved = session.saved().unwrap();
    assert_eq!(saved.len(), 1);
    assert_ne!(
        session.saved_revision(&saved[0]).unwrap(),
        session.revision(2).unwrap()
    );

    let s = diverged();
    s.mac.compare(&s.vault).use_this_hosts().unwrap();
    assert_eq!(s.wsl.state(&s.vault), SessionState::Diverged);
    let session = s.vault.session(Tool::Claude, &project(), &id());
    assert_eq!(session.revisions().unwrap(), [1, 2, 3]);
}

#[test]
fn choosing_this_host_keeps_what_only_grew_in_the_vault() {
    let s = setup();
    let log = format!("{ID}/subagents/agent-a.jsonl");
    s.wsl.say("start\n");
    s.wsl.write(&log, "a\n");
    s.wsl.push(&s.vault);
    s.mac.pull(&s.vault);
    s.wsl.write(&log, "a\nb\n");
    s.wsl.push(&s.vault);
    s.mac.say("mac\n");
    assert_eq!(s.mac.state(&s.vault), SessionState::Diverged);
    s.mac.compare(&s.vault).use_this_hosts().unwrap();
    assert_eq!(s.mac.state(&s.vault), SessionState::UpdateAvailable);
    s.mac.pull(&s.vault);
    assert_eq!(s.mac.read(&log), "a\nb\n");
    assert_eq!(s.mac.transcript(), "start\nmac\n");
}

#[test]
fn a_session_that_is_nowhere_is_an_error() {
    let s = setup();
    let result = compare(
        &s.wsl.session(),
        s.vault.session(Tool::Claude, &project(), &id()),
    );
    assert!(matches!(result, Err(Error::NoSession(_))));
}

#[test]
fn an_open_session_is_not_replaced() {
    let s = setup();
    s.wsl.say("one\n");
    s.wsl.push(&s.vault);
    s.mac.pull(&s.vault);
    s.wsl.say("two\n");
    s.wsl.push(&s.vault);
    let result = s.mac.compare(&s.vault).pull(Activity::Open);
    assert!(matches!(result, Err(Error::SessionOpen)));
    assert_eq!(s.mac.transcript(), "one\n");
}

#[test]
fn the_second_of_two_pushes_is_refused() {
    let s = setup();
    s.wsl.say("one\n");
    s.wsl.push(&s.vault);
    s.mac.pull(&s.vault);
    s.wsl.say("wsl\n");
    s.mac.say("mac\n");
    let (first, second) = (s.wsl.compare(&s.vault), s.mac.compare(&s.vault));
    first.push().unwrap();
    assert!(matches!(second.push(), Err(Error::VaultChanged)));
    assert_eq!(s.mac.state(&s.vault), SessionState::Diverged);
}

#[test]
fn a_session_that_grew_during_a_pull_is_left_alone() {
    let s = setup();
    s.wsl.say("one\n");
    s.wsl.push(&s.vault);
    s.mac.pull(&s.vault);
    s.wsl.say("two\n");
    s.wsl.push(&s.vault);
    let comparison = s.mac.compare(&s.vault);
    s.mac.say("new\n");
    let result = comparison.pull(Activity::Closed);
    assert!(matches!(result, Err(Error::LocalChanged)));
    assert_eq!(s.mac.transcript(), "one\nnew\n");
}

#[test]
fn deletions_do_not_travel() {
    let s = setup();
    let log = format!("{ID}/subagents/agent-a.jsonl");
    s.wsl.say("one\n");
    s.wsl.write(&log, "sub\n");
    s.wsl.push(&s.vault);
    fs::remove_file(s.wsl.path(&log)).unwrap();
    s.wsl.say("two\n");
    s.wsl.push(&s.vault);
    s.mac.pull(&s.vault);
    assert_eq!(s.mac.read(&log), "sub\n");

    fs::remove_file(s.wsl.path(&format!("{ID}.jsonl"))).unwrap();
    assert_eq!(s.wsl.state(&s.vault), SessionState::OnlyInVault);
}

#[test]
fn a_changed_small_file_follows_the_transcript() {
    let s = setup();
    let meta = format!("{ID}/subagents/agent-a.meta.json");
    s.wsl.say("one\n");
    s.wsl.write(&meta, "old");
    s.wsl.push(&s.vault);
    s.mac.pull(&s.vault);
    s.wsl.say("two\n");
    s.wsl.write(&meta, "new");
    s.wsl.push(&s.vault);
    s.mac.pull(&s.vault);
    assert_eq!(s.mac.read(&meta), "new");
    // The replaced one was not contained in the new one, so it was saved.
    let session = s.vault.session(Tool::Claude, &project(), &id());
    assert_eq!(session.saved().unwrap().len(), 1);
}

/// A vault whose connection drops after a number of operations.
struct Flaky {
    inner: FolderStore,
    left: Cell<usize>,
}

impl Flaky {
    fn spend(&self) -> Result<()> {
        let Some(left) = self.left.get().checked_sub(1) else {
            return Err(Error::Io {
                path: "vault".into(),
                source: io::ErrorKind::ConnectionReset.into(),
            });
        };
        self.left.set(left);
        Ok(())
    }
}

impl Store for Flaky {
    fn read(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.spend()?;
        self.inner.read(key)
    }

    fn create(&self, key: &str, bytes: &[u8]) -> Result<bool> {
        self.spend()?;
        self.inner.create(key, bytes)
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        self.spend()?;
        self.inner.list(prefix)
    }
}

/// Runs `action` with the connection dropping after 0, 1, 2... operations
/// until it succeeds, checking after each failure.
fn interrupt(
    s: &Setup,
    host: &Host,
    action: impl Fn(Comparison<'_>) -> Result<()>,
    check: impl Fn(),
) -> usize {
    for operations in 0..100 {
        let flaky = Vault::open(Flaky {
            inner: FolderStore::new(s.dir.path()),
            left: Cell::new(operations + 2),
        })
        .unwrap();
        let result = compare(
            &host.session(),
            flaky.session(Tool::Claude, &project(), &id()),
        )
        .and_then(&action);
        if result.is_ok() {
            return operations;
        }
        check();
    }
    panic!("never succeeded");
}

#[test]
fn an_interrupted_push_or_pull_changes_nothing_and_can_be_retried() {
    let s = setup();
    let log = format!("{ID}/subagents/agent-a.jsonl");
    s.wsl.say("one\n");
    s.wsl.push(&s.vault);
    s.mac.pull(&s.vault);
    s.wsl.say("two\n");
    s.wsl.write(&log, "sub\n");

    let push = |c: Comparison<'_>| c.push();
    let failures = interrupt(&s, &s.wsl, push, || {
        assert_eq!(s.mac.state(&s.vault), SessionState::UpToDate);
    });
    assert!(failures >= 4, "failed at every step: {failures}");

    let failures = interrupt(
        &s,
        &s.mac,
        |c| c.pull(Activity::Closed),
        || {
            assert_eq!(s.mac.transcript(), "one\n");
            assert!(!s.mac.path(&log).exists());
        },
    );
    assert!(failures >= 4, "failed at every step: {failures}");
    assert_eq!(s.mac.transcript(), "one\ntwo\n");
    assert_eq!(s.mac.read(&log), "sub\n");
    let leftovers = fs::read_dir(s.mac.path(&format!("{ID}/subagents"))).unwrap();
    assert_eq!(leftovers.count(), 1);
}

#[test]
fn a_damaged_vault_is_refused() {
    let s = setup();
    s.wsl.say("one\n");
    s.wsl.push(&s.vault);
    let session = s
        .dir
        .path()
        .join(format!("projects/code/app/sessions/{ID}"));
    for piece in fs::read_dir(session.join("pieces")).unwrap() {
        fs::write(piece.unwrap().path(), "junk").unwrap();
    }
    let result = s.mac.compare(&s.vault).pull(Activity::Closed);
    assert!(matches!(result, Err(Error::BadVault(_))));
    assert!(!s.mac.path(&format!("{ID}.jsonl")).exists());

    // A name that would land outside the session.
    let revision = session.join("revisions/00000001.json");
    let text = fs::read_to_string(&revision).unwrap();
    fs::write(
        &revision,
        text.replace("transcript.jsonl", "session/../../x"),
    )
    .unwrap();
    let result = s.mac.compare(&s.vault).pull(Activity::Closed);
    assert!(matches!(result, Err(Error::BadVault(_))));
}

#[test]
fn a_newer_vault_is_refused() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("vault.json"), r#"{"format":2}"#).unwrap();
    let result = Vault::open(FolderStore::new(dir.path()));
    assert!(matches!(result, Err(Error::NewerVault { .. })));
}

#[test]
fn a_session_of_many_files_does_not_keep_them_all_open() {
    let s = setup();
    s.wsl.say("one\n");
    for n in 0..300 {
        s.wsl.write(&format!("{ID}/tool-results/{n}.txt"), "result");
    }
    s.wsl.push(&s.vault);
    let most = Cell::new(0);
    let count = |_, _| most.set(most.get().max(open_files()));
    s.mac
        .compare(&s.vault)
        .reporting(&count)
        .pull(Activity::Closed)
        .unwrap();
    assert!(most.get() < 200, "{} files open", most.get());
    assert_eq!(s.mac.state(&s.vault), SessionState::UpToDate);
}

/// How many files this process has open, where that is easy to tell.
fn open_files() -> usize {
    fs::read_dir("/dev/fd").map_or(0, Iterator::count)
}
