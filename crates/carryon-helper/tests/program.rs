//! The real program, one copy as the vault and one working on sessions, with
//! this test passing messages between them as the app does.

#![allow(
    clippy::unwrap_used,
    reason = "a failed unwrap is how a test fails, in its helpers too"
)]

use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

use carryon_core::{path::claude_folder, session::Tool, sync::SessionState};
use carryon_helper::{
    Answer, Job, Listed, Message, OtherBranch, PROTOCOL, StoreReply, Task, frame,
    protocol::Target,
    remote_store::{RemoteStore, relay},
};

const ID: &str = "0b5e3c0e-7a51-4a55-9d3b-0f6c1f3d2a10";

struct Helper {
    child: Child,
    input: ChildStdin,
    output: ChildStdout,
}

impl Helper {
    fn start(claude: &Path, job: &Job) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_carryon-helper"))
            .args(["serve", &PROTOCOL.to_string()])
            .env("CLAUDE_CONFIG_DIR", claude)
            // Never this user's own.
            .env("CODEX_HOME", claude.with_file_name("codex"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        frame::write(&mut input, job, &[]).unwrap();
        Self {
            child,
            input,
            output,
        }
    }
}

struct Machine {
    folder: PathBuf,
    vault: PathBuf,
    /// What the last tasks said about how far they were.
    progress: RefCell<Vec<(u64, u64)>>,
}

impl Machine {
    fn new(root: &Path, name: &str) -> Self {
        let folder = root.join(name);
        fs::create_dir_all(folder.join("code/app")).unwrap();
        Self {
            folder,
            vault: root.join("vault"),
            progress: RefCell::default(),
        }
    }

    fn transcript(&self) -> PathBuf {
        let project = self.folder.join("code").join("app");
        let name = claude_folder(&project.display().to_string()).unwrap();
        self.folder
            .join("claude/projects")
            .join(name)
            .join(format!("{ID}.jsonl"))
    }

    fn ask(&self, task: Task) -> Result<Answer, String> {
        let claude = self.folder.join("claude");
        let folder = self.vault.display().to_string();
        let mut vault = Helper::start(&claude, &Job::Vault { folder });
        let code = self.folder.join("code").display().to_string();
        let mut work = Helper::start(
            &claude,
            &Job::Work {
                code,
                task,
                progress: true,
            },
        );
        let store = RemoteStore::new(&mut vault.output, &mut vault.input);
        let result = relay(&store, &mut work.output, &mut work.input, &|done, total| {
            self.progress.borrow_mut().push((done, total));
        })
        .unwrap();
        for mut helper in [vault, work] {
            drop(helper.input);
            assert!(helper.child.wait().unwrap().success());
        }
        result
    }

    fn list(&self) -> Vec<Listed> {
        match self.ask(Task::List) {
            Ok(Answer::Sessions(sessions)) => sessions,
            other => panic!("{other:?}"),
        }
    }
}

fn target() -> Target {
    serde_json::from_str(&format!(
        r#"{{"project":{{"root":"code","path":"app"}},"session":"{ID}"}}"#
    ))
    .unwrap()
}

#[test]
fn a_session_goes_to_another_machine_and_back() {
    let root = tempfile::tempdir().unwrap();
    // Links in the temporary folder's path would hide it from the root.
    let root = root.path().canonicalize().unwrap();
    let root = PathBuf::from(root.display().to_string().trim_start_matches(r"\\?\"));
    let (wsl, mac) = (Machine::new(&root, "wsl"), Machine::new(&root, "mac"));
    let cwd = wsl.folder.join("code").join("app").display().to_string();
    let mut text = serde_json::json!({"cwd": cwd, "aiTitle": "Test"}).to_string() + "\n";
    fs::create_dir_all(wsl.transcript().parent().unwrap()).unwrap();
    fs::write(wsl.transcript(), &text).unwrap();

    let listed = wsl.list();
    assert_eq!(listed[0].state, SessionState::OnlyHere);
    assert_eq!(listed[0].project, Some(target().project));
    assert_eq!(listed[0].title.as_deref(), Some("Test"));
    assert_eq!(listed[0].path.as_deref(), Some(&*cwd));

    assert_eq!(wsl.ask(Task::Push(target())), Ok(Answer::Synced));
    let size = text.len() as u64;
    assert_eq!(wsl.progress.take(), [(0, size), (size, size)]);
    assert_eq!(wsl.list()[0].state, SessionState::UpToDate);
    let listed = mac.list();
    assert_eq!(listed[0].state, SessionState::OnlyInVault);
    // What an interrupted first push leaves is not a session.
    let half = root.join(format!("vault/projects/code/half/sessions/{ID}/pieces"));
    fs::create_dir_all(&half).unwrap();
    assert_eq!(mac.list(), listed);
    assert_eq!(listed[0].title.as_deref(), Some("Test"));
    assert_eq!(listed[0].size, text.len() as u64);
    assert_eq!(mac.ask(Task::Pull(target())), Ok(Answer::Synced));
    assert_eq!(mac.progress.take(), [(0, size), (size, size)]);
    assert_eq!(fs::read_to_string(mac.transcript()).unwrap(), text);
    // Its transcript doesn't mention this machine's path yet.
    let listed = mac.list();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].state, SessionState::UpToDate);
    assert_eq!(listed[0].project, Some(target().project));

    let cwd = mac.folder.join("code").join("app").display().to_string();
    text += &(serde_json::json!({ "cwd": cwd }).to_string() + "\n");
    fs::write(mac.transcript(), &text).unwrap();
    assert_eq!(mac.list()[0].state, SessionState::ChangesToPush);
    assert_eq!(mac.ask(Task::Push(target())), Ok(Answer::Synced));
    assert_eq!(wsl.list()[0].state, SessionState::UpdateAvailable);

    // It is open here, so it has to wait.
    let record = wsl.folder.join("claude/sessions/1.json");
    fs::create_dir_all(record.parent().unwrap()).unwrap();
    let json = serde_json::json!({"pid": std::process::id(), "sessionId": ID});
    fs::write(&record, json.to_string()).unwrap();
    let problem = wsl.ask(Task::Pull(target())).unwrap_err();
    assert!(problem.contains("open there"), "{problem}");
    fs::remove_file(record).unwrap();
    assert_eq!(wsl.ask(Task::Pull(target())), Ok(Answer::Synced));
    assert_eq!(fs::read_to_string(wsl.transcript()).unwrap(), text);

    let third = Machine::new(&root, "third");
    fs::remove_dir(third.folder.join("code/app")).unwrap();
    let problem = third.ask(Task::Pull(target())).unwrap_err();
    assert!(problem.contains("isn't a Git project"), "{problem}");

    // It becomes one, and the next push says so.
    let git = wsl.folder.join("code/app/.git");
    fs::create_dir(&git).unwrap();
    assert_eq!(wsl.list()[0].in_git, Some(false), "nothing in it");
    fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    text += "{}\n";
    fs::write(wsl.transcript(), &text).unwrap();
    assert_eq!(wsl.list()[0].in_git, Some(true));
    assert_eq!(wsl.ask(Task::Push(target())), Ok(Answer::Synced));
    assert_eq!(third.list()[0].in_git, Some(true));
    let problem = third.ask(Task::Pull(target())).unwrap_err();
    assert!(problem.contains("clone it there first"), "{problem}");

    // Continued on another branch than the other machine is on.
    assert_eq!(wsl.list()[0].other_branch, None);
    text += "{\"gitBranch\":\"feat/x\",\"uuid\":\"1\",\"type\":\"user\"}\n";
    fs::write(wsl.transcript(), &text).unwrap();
    fs::write(git.join("HEAD"), "ref: refs/heads/feat/x\n").unwrap();
    assert_eq!(wsl.list()[0].other_branch, None, "the same");
    assert_eq!(wsl.ask(Task::Push(target())), Ok(Answer::Synced));
    let there = mac.folder.join("code/app/.git");
    fs::write(&there, "gitdir: ../real\n").unwrap();
    fs::create_dir(mac.folder.join("code/real")).unwrap();
    let head = mac.folder.join("code/real/HEAD");
    let on = |here: Option<&str>| {
        Some(OtherBranch {
            session: "feat/x".into(),
            here: here.map(Into::into),
        })
    };
    fs::write(&head, "ref: refs/heads/main\n").unwrap();
    let listed = &mac.list()[0];
    assert_eq!(listed.state, SessionState::UpdateAvailable);
    assert_eq!(listed.other_branch, on(Some("main")));
    assert_eq!(listed.branch.as_deref(), Some("feat/x"));
    let look = |on: &Machine| match on.ask(Task::Look(target().project)) {
        Ok(Answer::Place(place)) => (place.exists, place.branch),
        other => panic!("{other:?}"),
    };
    assert_eq!(look(&mac), (true, Some("main".into())));
    assert_eq!(look(&third), (false, None));
    fs::write(&head, "1234abcd\n").unwrap();
    assert_eq!(look(&mac), (true, None));
    assert_eq!(mac.list()[0].other_branch, on(None));
    fs::write(&head, "ref: refs/heads/feat/x\n").unwrap();
    assert_eq!(mac.list()[0].other_branch, None);
}

#[test]
fn a_deleted_session_can_come_back_from_the_vault() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let root = PathBuf::from(root.display().to_string().trim_start_matches(r"\\?\"));
    let pc = Machine::new(&root, "pc");
    let cwd = pc.folder.join("code").join("app").display().to_string();
    let text = serde_json::json!({"cwd": cwd, "aiTitle": "Test"}).to_string() + "\n";
    fs::create_dir_all(pc.transcript().parent().unwrap()).unwrap();
    fs::write(pc.transcript(), &text).unwrap();
    assert_eq!(pc.ask(Task::Push(target())), Ok(Answer::Synced));

    let modified = pc.list()[0].modified;
    let delete = |project| {
        pc.ask(Task::Delete {
            session: target().session,
            project,
            modified,
        })
    };
    assert!(delete(None).is_err(), "it is in a project");
    assert!(pc.transcript().exists());
    assert_eq!(delete(Some(target().project)), Ok(Answer::Deleted));
    assert!(!pc.transcript().exists());
    assert_eq!(pc.list()[0].state, SessionState::OnlyInVault);
    assert!(delete(Some(target().project)).is_err(), "it is gone");

    assert_eq!(pc.ask(Task::Pull(target())), Ok(Answer::Synced));
    assert_eq!(fs::read_to_string(pc.transcript()).unwrap(), text);
}

#[test]
fn a_codex_session_goes_to_another_machine_and_back() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let root = PathBuf::from(root.display().to_string().trim_start_matches(r"\\?\"));
    let (pc, mac) = (Machine::new(&root, "pc"), Machine::new(&root, "mac"));
    let file = |on: &Machine| {
        on.folder
            .join("codex/sessions/2026/01/02")
            .join(format!("rollout-2026-01-02T03-04-05-{ID}.jsonl"))
    };
    let app = |on: &Machine| on.folder.join("code").join("app").display().to_string();
    let line = |kind: &str, payload: serde_json::Value| {
        serde_json::json!({"type": kind, "payload": payload}).to_string() + "\n"
    };
    // It was started on another host, and continued here.
    let mut text = line(
        "session_meta",
        serde_json::json!({"cwd": "/elsewhere/app", "source": "cli"}),
    ) + &line("turn_context", serde_json::json!({"cwd": app(&pc)}))
        + &line(
            "event_msg",
            serde_json::json!({"type": "user_message", "message": "Add totals"}),
        );
    fs::create_dir_all(file(&pc).parent().unwrap()).unwrap();
    fs::write(file(&pc), &text).unwrap();
    let target = || Target {
        tool: Tool::Codex,
        ..target()
    };

    assert_eq!(pc.list()[0].title.as_deref(), Some("Add totals"));
    let name = serde_json::json!({"id": ID, "thread_name": "Totals"}).to_string();
    fs::write(pc.folder.join("codex/session_index.jsonl"), name + "\n").unwrap();
    let listed = pc.list();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].tool, Tool::Codex);
    assert_eq!(listed[0].state, SessionState::OnlyHere);
    assert_eq!(listed[0].project, Some(target().project));
    assert_eq!(listed[0].title.as_deref(), Some("Totals"));
    assert_eq!(pc.ask(Task::Push(target())), Ok(Answer::Synced));
    assert_eq!(pc.list()[0].state, SessionState::UpToDate);

    let listed = mac.list();
    assert_eq!(listed[0].tool, Tool::Codex);
    assert_eq!(listed[0].state, SessionState::OnlyInVault);
    assert_eq!(listed[0].title.as_deref(), Some("Totals"));
    let problem = mac.ask(Task::Pull(target())).unwrap_err();
    assert!(problem.contains("Codex hasn't been used"), "{problem}");
    fs::create_dir(mac.folder.join("codex")).unwrap();
    assert_eq!(mac.ask(Task::Pull(target())), Ok(Answer::Synced));
    assert_eq!(fs::read_to_string(file(&mac)).unwrap(), text);
    // Its own path isn't mentioned yet, but the vault knows the project.
    let listed = mac.list();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].state, SessionState::UpToDate);
    assert_eq!(listed[0].path, Some(app(&mac)));
    // Codex has no name for it there.
    assert_eq!(listed[0].title.as_deref(), Some("Totals"));

    text += &line("turn_context", serde_json::json!({"cwd": app(&mac)}));
    fs::write(file(&mac), &text).unwrap();
    assert_eq!(mac.ask(Task::Push(target())), Ok(Answer::Synced));
    assert_eq!(pc.list()[0].state, SessionState::UpdateAvailable);
    let locks = pc.folder.join("codex/thread-writer-locks");
    fs::create_dir(&locks).unwrap();
    let lock = fs::File::create(locks.join(format!("{ID}.lock"))).unwrap();
    lock.lock().unwrap();
    let problem = pc.ask(Task::Pull(target())).unwrap_err();
    assert!(problem.contains("open there"), "{problem}");
    drop(lock);
    assert_eq!(pc.ask(Task::Pull(target())), Ok(Answer::Synced));
    assert_eq!(fs::read_to_string(file(&pc)).unwrap(), text);

    // Continued on both.
    let said = |minute: u32| {
        format!(
            "{{\"timestamp\":\"1970-01-01T00:{minute:02}:00Z\",\"type\":\"event_msg\",\
             \"payload\":{{\"type\":\"agent_message\"}}}}\n"
        )
    };
    fs::write(file(&mac), text.clone() + &said(2)).unwrap();
    fs::write(file(&pc), text + &said(1)).unwrap();
    assert_eq!(mac.ask(Task::Push(target())), Ok(Answer::Synced));
    let apart = || pc.list().remove(0).apart.unwrap();
    assert_eq!((apart().said, apart().vault_said), (Some(60), Some(120)));
    assert!(!apart().settled);
    assert_eq!(pc.ask(Task::SetAside(target())), Ok(Answer::Synced));
    assert!(apart().settled);
}

#[test]
fn requests_stay_inside_the_vault() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("secret"), "x").unwrap();
    let folder = root.path().join("vault").display().to_string();
    let mut vault = Helper::start(root.path(), &Job::Vault { folder });
    let request = Message::Store(carryon_helper::StoreRequest::Read("../secret".into()));
    frame::write(&mut vault.input, &request, &[]).unwrap();
    let (reply, _) = frame::read::<StoreReply>(&mut vault.output)
        .unwrap()
        .unwrap();
    assert!(matches!(reply, StoreReply::Failed(_)), "{reply:?}");
    drop(vault.input);
    vault.child.wait().unwrap();
}

#[test]
fn another_versions_app_is_turned_away() {
    let run = Command::new(env!("CARGO_BIN_EXE_carryon-helper"))
        .args(["serve", "999"])
        .output()
        .unwrap();
    assert!(!run.status.success());
    assert!(String::from_utf8_lossy(&run.stderr).contains("another version"));
}
