//! The real window with made-up machines and sessions, to try the app without
//! touching anyone's: `cargo run -p carryon --example preview`.

#![windows_subsystem = "windows"]
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::expect_used,
    reason = "nothing depends on this"
)]

use std::{
    path::Path,
    sync::{Arc, Mutex},
    thread::sleep,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use carryon::{
    backend::Backend,
    main_window::{self, MainWindow},
};
use carryon_core::{
    path::ProjectKey,
    session::{SessionId, Tool},
    sync::{Apart, Progress, SessionState},
};
use carryon_helper::{Answer, Listed, Task, protocol::Place};
use carryon_hosts::{
    Check, Connection, HelperState, HelperStatus, Host, Outcome, Report, SyncError, VaultPlace,
    helper::HelperError,
};
use gpui_kit::{AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};

const HERE: &str = "This machine";
const FAILS: &str = "This one fails to save, on purpose";
const MB: u64 = 1024 * 1024;
const MINUTE: u64 = 60;
const HOUR: u64 = 60 * MINUTE;

struct Session {
    listed: Listed,
    copies: Vec<(&'static str, SessionState)>,
    in_vault: bool,
    /// The machines whose older copy is set aside.
    aside: Vec<String>,
}

struct MadeUp(Mutex<Vec<Session>>);

fn sessions() -> Vec<Session> {
    use SessionState::{ChangesToPush, Diverged, OnlyHere, UpToDate};
    use Tool::{Claude, Codex};
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let mut made = Vec::new();
    let mut add = |project: &str, title: &str, tool, ago, size, copies: &[_]| {
        let id = format!("0b5e3c0e-7a51-4a55-9d3b-{:012}", made.len());
        made.push(Session {
            aside: Vec::new(),
            in_vault: copies.iter().all(|(_, state)| *state != OnlyHere),
            listed: Listed {
                tool,
                id: SessionId::new(&id).unwrap(),
                project: Some(ProjectKey::new("code", project).unwrap()),
                path: Some(format!("/home/you/code/{project}")),
                title: Some(title.into()),
                modified: now.as_secs() - ago,
                size: size * MB,
                in_git: Some(true),
                automated: false,
                archived: title.contains("archived"),
                empty: false,
                branch: Some("main".into()),
                other_branch: None,
                apart: None,
                state: OnlyHere,
            },
            copies: copies.to_vec(),
        });
    };
    let shop = "web-shop";
    add(
        shop,
        "Add order totals to the checkout page",
        Claude,
        2 * MINUTE,
        45,
        &[(HERE, OnlyHere)],
    );
    add(
        shop,
        "Fix the login page",
        Codex,
        20 * MINUTE,
        109,
        &[("laptop", OnlyHere)],
    );
    add(
        shop,
        "Move product images to the new storage",
        Claude,
        HOUR,
        12,
        &[(HERE, UpToDate), ("laptop", UpToDate)],
    );
    add(
        shop,
        "Review the payment changes before release",
        Claude,
        3 * HOUR,
        31,
        &[("laptop", Diverged)],
    );
    add(
        shop,
        "Rename the product pages",
        Codex,
        150 * MINUTE,
        132,
        &[(HERE, Diverged), ("laptop", UpToDate)],
    );
    add(shop, FAILS, Claude, 4 * HOUR, 6, &[("server", OnlyHere)]);
    for n in 1..=12 {
        let title = format!("Older shop work, part {n}");
        add(
            shop,
            &title,
            Claude,
            (20 + n) * HOUR,
            n,
            &[("server", OnlyHere)],
        );
    }
    add(
        "game",
        "Player movement and camera",
        Claude,
        5 * HOUR,
        60,
        &[(HERE, ChangesToPush)],
    );
    add(
        "game",
        "Level editor ideas",
        Claude,
        26 * HOUR,
        8,
        &[("server", OnlyHere)],
    );
    add(
        "game",
        "Sound effects list",
        Codex,
        50 * HOUR,
        3,
        &[(HERE, UpToDate)],
    );
    add(
        "blog",
        "Write the launch post",
        Claude,
        70 * HOUR,
        2,
        &[("laptop", ChangesToPush)],
    );
    add("blog", "Only in the vault now", Claude, 80 * HOUR, 4, &[]);
    add(
        "blog",
        "An archived draft",
        Claude,
        90 * HOUR,
        1,
        &[(HERE, OnlyHere)],
    );
    made
}

fn good() -> Report {
    Report {
        checks: vec![Check {
            name: "Connection",
            outcome: Outcome::Good,
            detail: "Made up".into(),
            fix: None,
        }],
        helper: None,
        has_vault: false,
    }
}

impl Backend for MadeUp {
    fn distros(&self) -> Vec<String> {
        Vec::new()
    }

    fn is_awake(&self, _: &Connection) -> bool {
        true
    }

    fn verify(&self, host: &Host) -> Report {
        let mut report = good();
        report.helper = (host.connection != Connection::ThisMachine).then_some(HelperStatus {
            state: HelperState::Ready,
            target: Some("made-up"),
        });
        report
    }

    fn verify_vault(&self, _: &Host, _: &str) -> Report {
        good()
    }

    fn install_helper(&self, _: &Connection, _: &'static str) -> Result<(), HelperError> {
        Ok(())
    }

    fn uninstall_helper(&self, _: &Connection) -> Result<(), HelperError> {
        Ok(())
    }

    fn sync(
        &self,
        on: &Host,
        _: &VaultPlace,
        task: Task,
        progress: Progress<'_>,
    ) -> Result<Answer, SyncError> {
        let name = on.name();
        let target = match task {
            Task::List => {
                let sessions = self.0.lock().unwrap();
                let listed = sessions.iter().filter_map(|session| {
                    let copy = session.copies.iter().find(|(on, _)| *on == name);
                    let state = match copy {
                        Some((_, state)) => *state,
                        None => session.in_vault.then_some(SessionState::OnlyInVault)?,
                    };
                    // This machine's is the older one, and the laptop's isn't.
                    let last = session.listed.modified;
                    let (said, vault_said) = match name {
                        HERE => (last - 120 * HOUR, last),
                        _ => (last, last - 120 * HOUR),
                    };
                    let apart = (state == SessionState::Diverged).then(|| Apart {
                        said: Some(said),
                        vault_said: Some(vault_said),
                        vault_size: session.listed.size,
                        settled: session.aside.iter().any(|on| on == name),
                    });
                    Some(Listed {
                        state,
                        apart,
                        ..session.listed.clone()
                    })
                });
                return Ok(Answer::Sessions(listed.collect()));
            }
            Task::Look(project) => {
                return Ok(Answer::Place(Place {
                    path: format!("~/code/{}", project.path()),
                    exists: true,
                    branch: Some("main".into()),
                }));
            }
            Task::Delete { session, .. } => {
                let mut sessions = self.0.lock().unwrap();
                for made in sessions.iter_mut().filter(|s| s.listed.id == session) {
                    made.copies.retain(|(on, _)| *on != name);
                }
                sessions.retain(|s| s.in_vault || !s.copies.is_empty());
                return Ok(Answer::Deleted);
            }
            Task::SetAside(target) => {
                let mut sessions = self.0.lock().unwrap();
                for made in sessions
                    .iter_mut()
                    .filter(|s| s.listed.id == target.session)
                {
                    made.aside.push(name.into());
                }
                return Ok(Answer::Synced);
            }
            Task::Push(target)
            | Task::Pull(target)
            | Task::KeepBoth(target)
            | Task::UseThisHosts(target)
            | Task::UseTheVaults(target) => target,
        };
        let find = |s: &&mut Session| s.listed.id == target.session;
        let about = {
            let mut sessions = self.0.lock().unwrap();
            sessions.iter_mut().find(find).map(|s| s.listed.clone())
        };
        let about = about.expect("only those listed are asked for");
        for step in 0..=20 {
            progress(about.size * step / 20, about.size);
            sleep(Duration::from_millis(70));
        }
        if about.title.as_deref() == Some(FAILS) {
            return Err(SyncError::Failed("no space left on the disk".into()));
        }
        let mut sessions = self.0.lock().unwrap();
        if let Some(session) = sessions.iter_mut().find(find) {
            session.in_vault = true;
            session.copies.retain(|(on, _)| *on != name);
            let on = [HERE, "laptop", "server"]
                .into_iter()
                .find(|on| *on == name);
            session
                .copies
                .extend(on.map(|on| (on, SessionState::UpToDate)));
        }
        Ok(Answer::Synced)
    }
}

fn main() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/preview");
    std::fs::create_dir_all(&folder).unwrap();
    let settings = folder.join("settings.json");
    let made_up = r#"{
        "hosts": [
            {"connection": {"type": "this-machine"}, "code": "~/code"},
            {"connection": {"type": "ssh", "destination": "laptop"}, "code": "~/code"},
            {"connection": {"type": "ssh", "destination": "server"}, "code": "~/code"}
        ],
        "vault": {"host": {"type": "ssh", "destination": "server"}, "path": "~/vault"}
    }"#;
    std::fs::write(&settings, made_up).unwrap();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let bounds = Bounds::centered(None, size(px(1040.), px(700.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(840.), px(480.))),
                ..Default::default()
            };
            let machines = Arc::new(MadeUp(Mutex::new(sessions())));
            gpui_kit::open_window(options, cx, move |window, cx| {
                main_window::apply_theme(window, cx);
                cx.new(|cx| MainWindow::new(settings, machines, window, cx))
            })
            .detach();
        });
}
