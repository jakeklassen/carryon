//! Drives the real window, headless, with made-up machines.

#![allow(
    clippy::unwrap_used,
    reason = "a failed unwrap is how a test fails, in its helpers too"
)]

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use carryon::{
    Request,
    backend::Backend,
    main_window::{MainWindow, Page},
    update::{State, Updates},
};
use carryon_core::{
    path::ProjectKey,
    session::{SessionId, Tool},
    sync::{Apart, Progress, SessionState},
};
use carryon_helper::{
    Answer, Listed, OtherBranch, Task,
    protocol::{Place, Target},
};
use carryon_hosts::{
    Check, Config, Connection, HelperState, HelperStatus, Host, Outcome, Report, SyncError,
    VaultPlace, helper::HelperError,
};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Entity, SharedString, TestAppContext, VisualTestContext,
    Window, WindowOptions, px, size, test::TestWindowExt as _,
};
use tempfile::TempDir;

/// Every host but this machine starts without a helper.
#[derive(Default)]
struct MadeUp {
    helper_on: Mutex<Vec<Connection>>,
    vault_checks: AtomicUsize,
    /// What was asked for that changes something, and where.
    done: Mutex<Vec<(String, Task)>>,
    /// Who was asked for its sessions.
    asked: Mutex<Vec<String>>,
}

fn report(outcome: Outcome, detail: &str) -> Report {
    Report {
        checks: vec![Check {
            name: "Connection",
            outcome,
            detail: detail.into(),
            fix: None,
        }],
        helper: None,
        has_vault: false,
    }
}

impl MadeUp {
    /// `older` and `newer` continued the same Codex session, and the vault has
    /// the one from `newer`.
    fn split(&self, on: &str, task: Task) -> Answer {
        let mut done = self.done.lock().unwrap();
        if matches!(task, Task::Look(_)) {
            return Answer::Place(Place {
                path: "~/code/app".into(),
                exists: true,
                branch: None,
            });
        }
        if task != Task::List {
            done.push((on.into(), task));
            return Answer::Synced;
        }
        let settled = done
            .iter()
            .any(|(_, task)| matches!(task, Task::SetAside(_)));
        let copy = Listed {
            tool: Tool::Codex,
            ..listed(DIVERGED, SessionState::UpToDate)
        };
        Answer::Sessions(vec![if on == "newer" {
            copy
        } else {
            Listed {
                state: SessionState::Diverged,
                apart: Some(Apart {
                    said: Some(60),
                    vault_said: Some(120),
                    vault_size: 1,
                    settled,
                }),
                ..copy
            }
        }])
    }

    /// A machine with eight sessions. The second can't be saved.
    fn busy(&self, task: Task) -> Result<Answer, SyncError> {
        if let Task::Push(target) = &task {
            if target.session.to_string().ends_with('1') {
                return Err(SyncError::Failed("no space left".into()));
            }
            let mut done = self.done.lock().unwrap();
            done.push(("busy".into(), task));
            return Ok(Answer::Synced);
        }
        let done = self.done.lock().unwrap();
        let saved = |id: &str| {
            done.iter().any(
                |(_, task)| matches!(task, Task::Push(target) if target.session.to_string() == id),
            )
        };
        let id = |n| format!("0b5e3c0e-7a51-4a55-9d3b-0f6c1f3d2b0{n}");
        let sessions = (0..8).map(|n| Listed {
            modified: 8 - n,
            ..listed(
                &id(n),
                if saved(&id(n)) {
                    SessionState::UpToDate
                } else {
                    SessionState::OnlyHere
                },
            )
        });
        Ok(Answer::Sessions(sessions.collect()))
    }
}

impl Backend for MadeUp {
    fn distros(&self) -> Vec<String> {
        vec!["Ubuntu".into()]
    }

    fn is_awake(&self, on: &Connection) -> bool {
        !matches!(on, Connection::Wsl { .. })
    }

    fn verify(&self, host: &Host) -> Report {
        let mut report = report(Outcome::Good, &format!("{} {}", host.name(), host.code));
        report.has_vault = host.name() == "keeper";
        if host.connection != Connection::ThisMachine {
            let installed = self.helper_on.lock().unwrap().contains(&host.connection);
            report.helper = Some(HelperStatus {
                state: if installed {
                    HelperState::Ready
                } else if ["gone", "old", "stuck"].contains(&host.name()) {
                    HelperState::Outdated
                } else {
                    HelperState::Missing
                },
                target: Some("some-linux"),
            });
        }
        report
    }

    fn verify_vault(&self, _: &Host, path: &str) -> Report {
        self.vault_checks.fetch_add(1, Ordering::Relaxed);
        match path {
            "/forbidden" => report(Outcome::Bad, "no"),
            _ => report(Outcome::Good, "yes"),
        }
    }

    fn install_helper(&self, on: &Connection, target: &'static str) -> Result<(), HelperError> {
        if ["full", "stuck"].contains(&on.name()) {
            return Err(HelperError::Refused("no space left".into()));
        }
        assert_eq!(target, "some-linux");
        self.helper_on.lock().unwrap().push(on.clone());
        Ok(())
    }

    fn uninstall_helper(&self, _: &Connection) -> Result<(), HelperError> {
        self.helper_on.lock().unwrap().clear();
        Ok(())
    }

    fn sync(
        &self,
        on: &Host,
        _: &VaultPlace,
        task: Task,
        _: Progress<'_>,
    ) -> Result<Answer, SyncError> {
        if task == Task::List {
            self.asked.lock().unwrap().push(on.name().into());
        }
        if ["older", "newer"].contains(&on.name()) {
            return Ok(self.split(on.name(), task));
        }
        if on.name() == "gone" {
            return Err(SyncError::NoHelper("gone".into()));
        }
        if on.name() == "busy" {
            return self.busy(task);
        }
        let mut done = self.done.lock().unwrap();
        // One session on `laptop`, which can go to `desk` but not to `bare`.
        if ["laptop", "desk", "bare", "full"].contains(&on.name()) {
            let did = |task: fn(&Task) -> bool| done.iter().any(|(_, done)| task(done));
            let pushed = did(|task| matches!(task, Task::Push(_)));
            let pulled = did(|task| matches!(task, Task::Pull(_)));
            let state = match on.name() {
                "laptop" if !pushed => Some(SessionState::OnlyHere),
                "laptop" => Some(SessionState::UpToDate),
                "desk" if pulled => Some(SessionState::UpToDate),
                _ => pushed.then_some(SessionState::OnlyInVault),
            };
            return Ok(match &task {
                Task::List => Answer::Sessions(
                    state
                        .map(|state| Listed {
                            title: Some("Add order totals".into()),
                            branch: Some("feat/x".into()),
                            ..listed(HERE, state)
                        })
                        .into_iter()
                        .collect(),
                ),
                Task::Look(_) => Answer::Place(Place {
                    path: "~/code/app".into(),
                    exists: on.name() != "bare",
                    branch: Some("main".into()),
                }),
                Task::Pull(_) if on.name() == "full" => {
                    return Err(SyncError::Failed("no space left".into()));
                }
                _ => {
                    done.push((on.name().into(), task));
                    Answer::Synced
                }
            });
        }
        if task == Task::List {
            let pushed = !done.is_empty();
            let state = |state| {
                if pushed {
                    SessionState::UpToDate
                } else {
                    state
                }
            };
            return Ok(Answer::Sessions(vec![
                listed(HERE, state(SessionState::OnlyHere)),
                Listed {
                    other_branch: Some(OtherBranch {
                        session: "feat/x".into(),
                        here: Some("main".into()),
                    }),
                    ..listed(DIVERGED, SessionState::Diverged)
                },
                Listed {
                    automated: true,
                    ..listed(AUTOMATED, SessionState::OnlyHere)
                },
                Listed {
                    automated: true,
                    ..listed(AUTOMATED_SAVED, SessionState::UpToDate)
                },
            ]));
        }
        if matches!(task, Task::Look(_)) {
            return Ok(Answer::Place(Place {
                path: "~/code/app".into(),
                exists: true,
                branch: None,
            }));
        }
        done.push((on.name().into(), task));
        Ok(Answer::Synced)
    }
}

const HERE: &str = "0b5e3c0e-7a51-4a55-9d3b-0f6c1f3d2a10";
const DIVERGED: &str = "0b5e3c0e-7a51-4a55-9d3b-0f6c1f3d2a11";
const AUTOMATED: &str = "0b5e3c0e-7a51-4a55-9d3b-0f6c1f3d2a12";
const AUTOMATED_SAVED: &str = "0b5e3c0e-7a51-4a55-9d3b-0f6c1f3d2a13";

fn listed(id: &str, state: SessionState) -> Listed {
    Listed {
        tool: Tool::Claude,
        id: SessionId::new(id).unwrap(),
        project: Some(ProjectKey::new("code", "app").unwrap()),
        path: Some("/home/you/code/app".into()),
        title: Some("Fix it".into()),
        modified: 0,
        size: 1,
        in_git: Some(true),
        automated: false,
        archived: false,
        empty: false,
        branch: None,
        other_branch: None,
        apart: None,
        state,
    }
}

struct Opened {
    window: AnyWindowHandle,
    view: Entity<MainWindow>,
    machines: Arc<MadeUp>,
    settings: PathBuf,
    _dir: TempDir,
}

impl Opened {
    fn act(&self, cx: &mut TestAppContext, f: impl FnOnce(&mut Window, &mut App)) {
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            f(window, cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        self.act(cx, |window, cx| window.click(id, cx));
    }

    fn click_id(&self, cx: &mut TestAppContext, id: String) {
        self.act(cx, |window, cx| window.click(SharedString::from(id), cx));
    }

    fn type_in(&self, cx: &mut TestAppContext, id: &'static str, text: &str) {
        self.act(cx, |window, cx| {
            window.click(id, cx);
            window.press("secondary-a", cx);
            window.input(text, cx);
        });
    }

    fn page(&self, cx: &mut TestAppContext) -> Page {
        cx.update(|cx| self.view.read(cx).page().clone())
    }

    fn saved(&self) -> Config {
        Config::load(&self.settings).unwrap()
    }
}

async fn open(cx: &mut TestAppContext, settings: Option<&str>) -> Opened {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("settings.json");
    if let Some(text) = settings {
        std::fs::write(&path, text).unwrap();
    }
    let machines = Arc::new(MadeUp::default());
    let backend = machines.clone();
    let opening = cx.update(|cx| {
        gpui_kit::init(cx);
        let path = path.clone();
        gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
            cx.new(|cx| MainWindow::new(path, backend, window, cx))
        })
    });
    let (window, view) = opening.await.unwrap();
    cx.run_until_parked();
    Opened {
        window,
        view,
        machines,
        settings: path,
        _dir: dir,
    }
}

#[gpui_kit::test]
async fn a_distro_and_an_ssh_host_are_added_and_saved(cx: &mut TestAppContext) {
    let opened = open(cx, None).await;
    opened.click(cx, "add-Ubuntu");
    let ubuntu = Connection::Wsl {
        distro: "Ubuntu".into(),
    };
    assert_eq!(opened.page(cx), Page::Host(ubuntu.clone()));
    opened.act(cx, |window, _| {
        assert!(window.try_find("check-Connection").is_some());
        assert!(window.try_find("add-Ubuntu").is_none(), "no longer offered");
    });

    opened.type_in(cx, "ssh-name", "mini");
    opened.click(cx, "add-ssh");
    let mini = Connection::ssh("mini").unwrap();
    assert_eq!(opened.page(cx), Page::Host(mini.clone()));
    let hosts: Vec<_> = opened
        .saved()
        .hosts
        .into_iter()
        .map(|host| host.connection)
        .collect();
    assert_eq!(hosts, [Connection::ThisMachine, ubuntu, mini]);
}

#[gpui_kit::test]
async fn hosts_can_be_chosen_with_the_keyboard(cx: &mut TestAppContext) {
    let opened = open(cx, None).await;
    opened.click(cx, "add-Ubuntu");
    opened.click(cx, "host-Local-This machine");
    assert_eq!(opened.page(cx), Page::Host(Connection::ThisMachine));
    opened.act(cx, |window, cx| window.press("tab", cx));
    opened.act(cx, |window, cx| window.press("enter", cx));
    assert!(matches!(
        opened.page(cx),
        Page::Host(Connection::Wsl { .. })
    ));
}

#[gpui_kit::test]
async fn a_name_ssh_would_read_as_an_option_is_not_added(cx: &mut TestAppContext) {
    let opened = open(cx, None).await;
    opened.type_in(cx, "ssh-name", "-oProxyCommand=x");
    opened.act(cx, |window, cx| window.press("enter", cx));
    assert_eq!(opened.page(cx), Page::Host(Connection::ThisMachine));
}

#[gpui_kit::test]
async fn the_code_folder_is_saved_when_checked(cx: &mut TestAppContext) {
    let opened = open(cx, None).await;
    opened.type_in(cx, "code-folder", r"D:\code");
    opened.click(cx, "check-host");
    assert_eq!(opened.saved().hosts[0].code, r"D:\code");
}

#[gpui_kit::test]
async fn the_code_folder_can_be_picked(cx: &mut TestAppContext) {
    let opened = open(cx, None).await;
    let start = if cfg!(windows) { "" } else { "~/code" };
    assert_eq!(
        cx.update(|cx| opened.view.read(cx).config().hosts[0].code.clone()),
        start
    );

    opened.click(cx, "browse");
    cx.simulate_path_prompt_response(|_| None);
    cx.run_until_parked();
    assert!(!opened.settings.exists(), "cancelling changes nothing");

    let picked = PathBuf::from("picked");
    opened.click(cx, "browse");
    cx.simulate_path_prompt_response(|options| {
        assert!(options.directories && !options.files);
        Some(vec![picked])
    });
    cx.run_until_parked();
    assert_eq!(opened.saved().hosts[0].code, "picked");
}

#[gpui_kit::test]
async fn only_a_working_vault_is_used(cx: &mut TestAppContext) {
    let opened = open(cx, None).await;
    opened.type_in(cx, "ssh-name", "mini");
    opened.click(cx, "add-ssh");
    opened.click(cx, "vault");
    opened.click(cx, "vault-on-mini");
    opened.type_in(cx, "vault-folder", "/forbidden");
    opened.click(cx, "check-vault");
    assert_eq!(opened.saved().vault, None);

    opened.type_in(cx, "vault-folder", "~/carryon-vault");
    opened.click(cx, "check-vault");
    let vault = opened.saved().vault.unwrap();
    assert_eq!(
        (vault.host.name(), &*vault.path),
        ("mini", "~/carryon-vault")
    );

    // Its host can't be removed while it holds the vault.
    opened.click(cx, "host-SSH-mini");
    opened.click(cx, "remove-host");
    assert_eq!(opened.saved().hosts.len(), 2);
}

#[gpui_kit::test]
async fn damaged_settings_are_shown_and_left_alone(cx: &mut TestAppContext) {
    let opened = open(cx, Some("{ oops")).await;
    opened.act(cx, |window, _| {
        assert!(window.try_find("problem").is_some());
    });
    opened.click(cx, "add-Ubuntu");
    let text = std::fs::read_to_string(&opened.settings).unwrap();
    assert_eq!(text, "{ oops");
}

#[gpui_kit::test]
async fn the_helper_is_installed_only_when_asked(cx: &mut TestAppContext) {
    let opened = open(cx, None).await;
    opened.act(cx, |window, _| {
        assert!(
            window.try_find("install-helper").is_none(),
            "this machine needs none"
        );
    });
    opened.type_in(cx, "ssh-name", "mini");
    opened.click(cx, "add-ssh");
    opened.act(cx, |window, _| {
        assert!(
            window.try_find("install-helper").is_some()
                && window.try_find("uninstall-helper").is_none()
        );
    });
    opened.click(cx, "install-helper");
    opened.act(cx, |window, _| {
        assert!(
            window.try_find("install-helper").is_none()
                && window.try_find("uninstall-helper").is_some()
        );
    });
    opened.click(cx, "uninstall-helper");
    opened.act(cx, |window, _| {
        assert!(window.try_find("install-helper").is_some());
    });

    opened.type_in(cx, "ssh-name", "full");
    opened.click(cx, "add-ssh");
    opened.click(cx, "install-helper");
    opened.act(cx, |window, _| {
        assert!(
            window.try_find("problem").is_some() && window.try_find("install-helper").is_some()
        );
    });
}

#[gpui_kit::test]
async fn older_helpers_are_updated_together_or_one_by_one(cx: &mut TestAppContext) {
    let settings = r#"{
        "hosts": [
            {"connection": {"type": "ssh", "destination": "old"}, "code": "~/code"},
            {"connection": {"type": "ssh", "destination": "gone"}, "code": "~/code"},
            {"connection": {"type": "ssh", "destination": "stuck"}, "code": "~/code"},
            {"connection": {"type": "ssh", "destination": "bare"}, "code": "~/code"}
        ],
        "vault": {"host": {"type": "ssh", "destination": "old"}, "path": "~/vault"}
    }"#;
    let opened = open(cx, Some(settings)).await;
    let there = |opened: &Opened, cx: &mut TestAppContext| {
        let mut there = Vec::new();
        opened.act(cx, |window, _| {
            for id in [
                "update-all",
                "update-old",
                "update-gone",
                "update-stuck",
                "problem",
            ] {
                if window.try_find(id).is_some() {
                    there.push(id);
                }
            }
        });
        there
    };
    assert_eq!(
        there(&opened, cx),
        ["update-all", "update-old", "update-gone", "update-stuck"]
    );
    opened.click(cx, "update-old");
    assert_eq!(
        opened.page(cx),
        Page::Sessions,
        "it isn't the host's own row"
    );
    assert_eq!(
        there(&opened, cx),
        ["update-all", "update-gone", "update-stuck"]
    );
    // One that fails doesn't stop the others.
    opened.click(cx, "update-all");
    assert_eq!(there(&opened, cx), ["update-stuck", "problem"]);
    let updated: Vec<_> = {
        let on = opened.machines.helper_on.lock().unwrap();
        on.iter().map(|on| on.name().to_string()).collect()
    };
    assert_eq!(updated, ["old", "gone"], "none is installed on bare");
}

#[gpui_kit::test]
async fn a_full_folder_shows_only_the_latest_at_first(cx: &mut TestAppContext) {
    let settings = r#"{
        "hosts": [{"connection": {"type": "ssh", "destination": "busy"}, "code": "~/code"}],
        "vault": {"host": {"type": "ssh", "destination": "busy"}, "path": "~/vault"}
    }"#;
    let opened = open(cx, Some(settings)).await;
    let shown = |opened: &Opened, cx: &mut TestAppContext| {
        let mut shown = 0;
        opened.act(cx, |window, _| {
            let id = |n: &i32| format!("session-0b5e3c0e-7a51-4a55-9d3b-0f6c1f3d2b0{n}");
            shown = (0..8)
                .take_while(|n| window.try_find(id(n)).is_some())
                .count();
        });
        shown
    };
    assert_eq!(shown(&opened, cx), 5);
    opened.click(cx, "more-app");
    assert!(shown(&opened, cx) > 5);
    opened.act(cx, |window, _| window.resize(size(px(1000.), px(1200.))));
    assert_eq!(shown(&opened, cx), 8);
    opened.click(cx, "more-app");
    assert_eq!(shown(&opened, cx), 5);
    // What was searched for is never held back.
    opened.type_in(cx, "find-session", "fix");
    assert_eq!(shown(&opened, cx), 8);
}

#[gpui_kit::test]
async fn picked_sessions_are_saved_and_one_that_fails_stays_picked(cx: &mut TestAppContext) {
    let settings = r#"{
        "hosts": [{"connection": {"type": "ssh", "destination": "busy"}, "code": "~/code"}],
        "vault": {"host": {"type": "ssh", "destination": "busy"}, "path": "~/vault"}
    }"#;
    let opened = open(cx, Some(settings)).await;
    let id = |n: u32| format!("0b5e3c0e-7a51-4a55-9d3b-0f6c1f3d2b0{n}");
    let saved = |opened: &Opened| {
        let done = opened.machines.done.lock().unwrap();
        let ids = done.iter().map(|(_, task)| match task {
            Task::Push(target) => target.session.to_string(),
            other => panic!("{other:?}"),
        });
        ids.collect::<Vec<_>>()
    };
    // Nothing is picked until the user does.
    opened.click(cx, "save-picked");
    assert_eq!(saved(&opened).len(), 0);
    opened.click_id(cx, format!("pick-{}", id(0)));
    opened.click_id(cx, format!("pick-{}", id(1)));
    opened.click(cx, "save-picked");
    assert_eq!(saved(&opened), [id(0)]);
    opened.act(cx, |window, _| {
        assert!(window.try_find("outcome").is_some());
        assert!(window.try_find("saving").is_none());
        let there = |n| window.try_find(format!("pick-{}", id(n))).is_some();
        assert!(!there(0), "there is nothing left to save");
        assert!(there(1));
    });
    // The folder's takes those that aren't shown too, and doesn't close it.
    opened.click(cx, "pick-folder-app");
    opened.act(cx, |window, _| {
        assert!(window.try_find(format!("session-{}", id(2))).is_some());
    });
    opened.click(cx, "save-picked");
    assert_eq!(saved(&opened), [0, 2, 3, 4, 5, 6, 7].map(id));
    // Only the one that failed is left, and it can be let go.
    opened.click(cx, "pick-all");
    opened.click(cx, "save-picked");
    assert_eq!(saved(&opened).len(), 7);
}

#[gpui_kit::test]
async fn a_conflict_is_settled_where_it_is(cx: &mut TestAppContext) {
    let settings = r#"{
        "hosts": [
            {"connection": {"type": "ssh", "destination": "mini"}, "code": "~/code"},
            {"connection": {"type": "ssh", "destination": "gone"}, "code": "~/code"}
        ],
        "vault": {"host": {"type": "ssh", "destination": "mini"}, "path": "~/vault"}
    }"#;
    let opened = open(cx, Some(settings)).await;
    assert_eq!(opened.page(cx), Page::Sessions);
    assert_eq!(opened.machines.vault_checks.load(Ordering::Relaxed), 1);
    opened.act(cx, |window, _| {
        // Without opening either host.
        assert!(window.try_find("update-gone").is_some());
        assert!(window.try_find("update-mini").is_none());
    });
    let shown = |window: &mut Window, id: &str| window.try_find(format!("session-{id}")).is_some();
    opened.act(cx, |window, _| {
        assert!(!shown(window, AUTOMATED));
        assert!(shown(window, AUTOMATED_SAVED), "it was saved");
    });
    opened.click(cx, "toggle-hidden");
    opened.act(cx, |window, _| assert!(shown(window, AUTOMATED)));
    opened.click(cx, "toggle-hidden");
    opened.act(cx, |window, _| assert!(!shown(window, AUTOMATED)));

    opened.click_id(cx, format!("open-{DIVERGED}"));
    opened.act(cx, |window, _| {
        for id in ["keep-both", "use-hosts", "use-vaults"] {
            let id = format!("{id}-mini-{DIVERGED}");
            assert!(window.try_find(id).is_some());
        }
        for id in ["save", "send-mini", "send-gone", "continue-here"] {
            let id = format!("{id}-{DIVERGED}");
            assert!(window.try_find(id).is_none(), "the user chooses first");
        }
    });
    opened.click_id(cx, format!("keep-both-mini-{DIVERGED}"));
    let target = Target {
        tool: Tool::Claude,
        project: ProjectKey::new("code", "app").unwrap(),
        session: SessionId::new(DIVERGED).unwrap(),
    };
    assert_eq!(
        *opened.machines.done.lock().unwrap(),
        [("mini".to_string(), Task::KeepBoth(target))]
    );
    opened.act(cx, |window, _| {
        assert!(window.try_find("outcome").is_some());
    });
}

#[gpui_kit::test]
async fn an_older_copy_only_takes_over_after_a_second_click(cx: &mut TestAppContext) {
    let settings = r#"{
        "hosts": [
            {"connection": {"type": "ssh", "destination": "older"}, "code": "~/code"},
            {"connection": {"type": "ssh", "destination": "newer"}, "code": "~/code"}
        ],
        "vault": {"host": {"type": "ssh", "destination": "newer"}, "path": "~/vault"}
    }"#;
    let opened = open(cx, Some(settings)).await;
    let button = |name: &str| format!("{name}-older-{DIVERGED}");
    let there = |window: &mut Window, name: &str| window.try_find(button(name)).is_some();
    opened.click_id(cx, format!("open-{DIVERGED}"));
    opened.act(cx, |window, _| {
        assert!(!there(window, "sure"));
        assert!(!there(window, "use-vaults"), "Codex would mix them up");
    });
    opened.click_id(cx, button("use-hosts"));
    opened.act(cx, |window, _| {
        assert!(there(window, "sure"));
        assert!(!there(window, "use-hosts"));
    });
    opened.click_id(cx, button("cancel"));
    opened.act(cx, |window, _| assert!(!there(window, "sure")));
    assert!(opened.machines.done.lock().unwrap().is_empty());

    opened.click_id(cx, button("set-aside"));
    assert!(matches!(
        &opened.machines.done.lock().unwrap()[..],
        [(on, Task::SetAside(_))] if on == "older"
    ));
    opened.act(cx, |window, _| {
        assert!(!there(window, "use-hosts"), "nothing is left to choose");
        assert!(!there(window, "set-aside"));
    });
}

#[gpui_kit::test]
async fn coming_back_reads_the_sessions_again_but_wakes_nothing(cx: &mut TestAppContext) {
    let settings = r#"{
        "hosts": [
            {"connection": {"type": "ssh", "destination": "laptop"}, "code": "~/code"},
            {"connection": {"type": "wsl", "distro": "Ubuntu"}, "code": "~/code"}
        ],
        "vault": {"host": {"type": "ssh", "destination": "laptop"}, "path": "~/vault"}
    }"#;
    let opened = open(cx, Some(settings)).await;
    let come_back = |cx: &mut TestAppContext| {
        opened.act(cx, |window, _| window.activate_window());
        VisualTestContext::from_window(opened.window, cx).deactivate_window();
        opened.machines.asked.lock().unwrap().clear();
        opened.act(cx, |window, _| window.activate_window());
        opened.machines.asked.lock().unwrap().clone()
    };
    assert!(come_back(cx).is_empty(), "it was only just read");
    cx.executor().advance_clock(Duration::from_secs(60));
    VisualTestContext::from_window(opened.window, cx).deactivate_window();
    opened.machines.asked.lock().unwrap().clear();
    opened.act(cx, |window, _| window.activate_window());
    assert_eq!(*opened.machines.asked.lock().unwrap(), ["laptop"]);
    opened.click(cx, "refresh");
    let asked = opened.machines.asked.lock().unwrap().clone();
    assert!(asked.contains(&"Ubuntu".into()), "{asked:?}");
}

#[gpui_kit::test]
async fn a_vault_found_on_a_host_is_offered(cx: &mut TestAppContext) {
    let opened = open(cx, None).await;
    let offered = |window: &mut Window| window.try_find("use-found-vault").is_some();
    opened.act(cx, |window, _| assert!(!offered(window)));
    opened.type_in(cx, "ssh-name", "keeper");
    opened.click(cx, "add-ssh");
    opened.click(cx, "sessions-page");
    opened.act(cx, |window, _| {
        assert!(offered(window));
        assert!(window.try_find("sessions-need-vault").is_some());
    });
    opened.click(cx, "use-found-vault");
    opened.act(cx, |window, _| {
        assert!(!offered(window));
        assert!(window.try_find("sessions-need-vault").is_none());
        assert!(window.try_find(format!("session-{HERE}")).is_some());
    });
}

const MACHINES: &str = r#"{
    "hosts": [
        {"connection": {"type": "ssh", "destination": "laptop"}, "code": "~/code"},
        {"connection": {"type": "ssh", "destination": "desk"}, "code": "~/code"},
        {"connection": {"type": "ssh", "destination": "bare"}, "code": "~/code"},
        {"connection": {"type": "ssh", "destination": "full"}, "code": "~/code"},
        {"connection": {"type": "ssh", "destination": "gone"}, "code": "~/code"}
    ],
    "vault": {"host": {"type": "ssh", "destination": "desk"}, "path": "~/vault"}
}"#;

#[gpui_kit::test]
async fn a_session_is_found_and_sent_from_one_list(cx: &mut TestAppContext) {
    let opened = open(cx, Some(MACHINES)).await;
    let there = |window: &mut Window, id: String| window.try_find(id).is_some();
    opened.act(cx, |window, _| {
        assert!(there(window, format!("session-{HERE}")));
        assert!(there(window, "unread-gone".into()), "said, not in the way");
    });
    opened.type_in(cx, "find-session", "something else");
    opened.act(cx, |window, _| {
        assert!(!there(window, format!("session-{HERE}")));
    });
    opened.type_in(cx, "find-session", "totals feat/x");
    opened.act(cx, |window, _| {
        assert!(there(window, format!("session-{HERE}")));
    });
    opened.click(cx, "only-desk");
    opened.act(cx, |window, _| {
        assert!(!there(window, format!("session-{HERE}")));
    });
    opened.click(cx, "only-all");

    opened.click_id(cx, format!("open-{HERE}"));
    opened.act(cx, |window, _| {
        assert!(there(window, format!("save-{HERE}")), "or just save it");
    });
    // Its folder isn't there, so nothing happens.
    opened.click_id(cx, format!("send-bare-{HERE}"));
    assert!(opened.machines.done.lock().unwrap().is_empty());
    opened.click_id(cx, format!("send-desk-{HERE}"));
    let target = Target {
        tool: Tool::Claude,
        project: ProjectKey::new("code", "app").unwrap(),
        session: SessionId::new(HERE).unwrap(),
    };
    let push = ("laptop".to_string(), Task::Push(target.clone()));
    assert_eq!(
        *opened.machines.done.lock().unwrap(),
        [push, ("desk".to_string(), Task::Pull(target))]
    );
    opened.act(cx, |window, _| {
        assert!(there(window, "outcome".into()));
        assert!(!there(window, format!("send-desk-{HERE}")), "it has it now");
        assert!(!there(window, format!("save-{HERE}")), "so does the vault");
    });
}

#[gpui_kit::test]
async fn a_session_is_saved_even_when_it_cannot_be_sent(cx: &mut TestAppContext) {
    let opened = open(cx, Some(MACHINES)).await;
    opened.click_id(cx, format!("open-{HERE}"));
    opened.click_id(cx, format!("send-full-{HERE}"));
    let done = opened.machines.done.lock().unwrap().clone();
    assert!(matches!(&done[..], [(on, Task::Push(_))] if on == "laptop"));
    opened.act(cx, |window, _| {
        assert!(window.try_find(format!("save-{HERE}")).is_none());
        assert!(window.try_find(format!("send-full-{HERE}")).is_some());
    });
}

#[gpui_kit::test]
async fn a_session_is_deleted_where_asked_after_a_second_click(cx: &mut TestAppContext) {
    let opened = open(cx, Some(MACHINES)).await;
    let delete = format!("delete-laptop-{HERE}");
    opened.act(cx, |window, _| {
        assert!(window.try_find(delete.clone()).is_none());
    });
    opened.click_id(cx, format!("ask-delete-{HERE}"));
    opened.act(cx, |window, _| {
        // Only where it is, and not among the machines to send it to.
        assert!(window.try_find(format!("delete-desk-{HERE}")).is_none());
        assert!(window.try_find(format!("send-desk-{HERE}")).is_none());
    });
    assert!(opened.machines.done.lock().unwrap().is_empty());
    opened.click_id(cx, delete);
    assert_eq!(
        *opened.machines.done.lock().unwrap(),
        [(
            "laptop".to_string(),
            Task::Delete {
                session: SessionId::new(HERE).unwrap(),
                project: Some(ProjectKey::new("code", "app").unwrap()),
                modified: 0,
            }
        )]
    );
    opened.act(cx, |window, _| {
        assert!(window.try_find("outcome").is_some());
        assert!(window.try_find(format!("delete-laptop-{HERE}")).is_none());
    });
}

#[gpui_kit::test]
async fn sessions_are_in_folders_that_close(cx: &mut TestAppContext) {
    let opened = open(cx, Some(MACHINES)).await;
    let shown = |opened: &Opened, cx: &mut TestAppContext| {
        let mut shown = (false, false);
        opened.act(cx, |window, _| {
            let there = |id: String| window.try_find(id).is_some();
            shown = (there("folder-app".into()), there(format!("session-{HERE}")));
        });
        shown
    };
    assert_eq!(shown(&opened, cx), (true, true));
    opened.click(cx, "folder-app");
    assert_eq!(shown(&opened, cx), (true, false));

    // Searching looks in closed ones too, which are closed again after.
    opened.type_in(cx, "find-session", "totals");
    assert_eq!(shown(&opened, cx), (true, true));
    opened.act(cx, |window, cx| {
        window.press("secondary-a", cx);
        window.press("backspace", cx);
    });
    assert_eq!(shown(&opened, cx), (true, false));

    opened.click(cx, "toggle-folders");
    assert_eq!(shown(&opened, cx), (true, true));
    opened.click(cx, "toggle-folders");
    assert_eq!(shown(&opened, cx), (true, false));

    // One list has no folders to be closed.
    opened.click(cx, "by-folder");
    assert_eq!(shown(&opened, cx), (false, true));
    opened.click(cx, "by-folder");
    assert_eq!(shown(&opened, cx), (true, false));
}

#[gpui_kit::test]
async fn sessions_wait_for_a_vault(cx: &mut TestAppContext) {
    let opened = open(cx, None).await;
    opened.click(cx, "sessions-page");
    opened.act(cx, |window, _| {
        assert!(window.try_find("sessions-need-vault").is_some());
    });
}

#[gpui_kit::test]
async fn a_downloaded_release_is_offered(cx: &mut TestAppContext) {
    let opened = open(cx, None).await;
    opened.act(cx, |window, _| {
        assert!(window.try_find("version").is_some());
        assert!(window.try_find("restart-to-update").is_none());
    });
    let (requests, mut asked) = futures::channel::mpsc::unbounded();
    let state = State::Ready("0.2.0".into());
    cx.update(|cx| cx.set_global(Updates { state, requests }));
    opened.click(cx, "restart-to-update");
    assert_eq!(asked.try_recv().ok(), Some(Request::Update));
    opened.act(cx, |window, _| {
        assert!(window.try_find("check-for-updates").is_none());
    });
}

#[gpui_kit::test]
async fn looks_for_updates_when_asked(cx: &mut TestAppContext) {
    let opened = open(cx, None).await;
    let (requests, mut asked) = futures::channel::mpsc::unbounded();
    let set = |cx: &mut TestAppContext, state| {
        let requests = requests.clone();
        cx.update(|cx| cx.set_global(Updates { state, requests }));
    };
    for state in [State::UpToDate, State::Failed] {
        set(cx, state);
        opened.click(cx, "check-for-updates");
        assert_eq!(asked.try_recv().ok(), Some(Request::CheckForUpdates));
        opened.act(cx, |window, _| {
            assert!(window.try_find("update-note").is_some());
        });
    }
    // Asking again wouldn't make it faster.
    for state in [State::Checking, State::Downloading("0.2.0".into())] {
        set(cx, state);
        opened.click(cx, "check-for-updates");
        assert!(asked.try_recv().is_err());
    }
    set(cx, State::Unsupported);
    opened.act(cx, |window, _| {
        assert!(window.try_find("update-note").is_some());
        assert!(window.try_find("check-for-updates").is_none());
    });
}
