//! Lists, pushes and pulls from a terminal. Hosts are `local`, `wsl:<distro>`
//! or `ssh:<name>`:
//! `cargo run -p carryon-hosts --example sync -- wsl:Ubuntu ~/code ssh:mini ~/carryon-vault list`.
//! `push` and `pull` take a project, such as `games/chess`, and a session ID.
//! They and `keep-both` are for Codex when `codex` comes last.

use std::time::Instant;

use carryon_core::{
    path::ProjectKey,
    session::{SessionId, Tool},
};
use carryon_helper::{Answer, Task, protocol::Target};
use carryon_hosts::{Connection, Host, VaultPlace, sync};

fn connection(name: &str) -> Connection {
    match name.split_once(':') {
        Some(("wsl", distro)) => Connection::Wsl {
            distro: distro.into(),
        },
        Some(("ssh", name)) => Connection::ssh(name).expect("a host name"),
        _ => Connection::ThisMachine,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [host, code, vault, path, task, target @ ..] = &args[..] else {
        panic!("host, code folder, vault host, vault folder, list|push|pull");
    };
    let host = Host {
        connection: connection(host),
        code: code.clone(),
    };
    let vault = VaultPlace {
        host: connection(vault),
        path: path.clone(),
    };
    let target = || Target {
        tool: if target.last().is_some_and(|last| last == "codex") {
            Tool::Codex
        } else {
            Tool::Claude
        },
        project: ProjectKey::new("code", &target[0]).expect("a project"),
        session: SessionId::new(&target[1]).expect("a session ID"),
    };
    let task = match &**task {
        "list" => Task::List,
        "push" => Task::Push(target()),
        "pull" => Task::Pull(target()),
        "keep-both" => Task::KeepBoth(target()),
        other => panic!("not a task: {other}"),
    };
    let start = Instant::now();
    match sync::run(&host, &vault, task, &|_, _| {}) {
        Ok(Answer::Sessions(sessions)) => {
            println!("{} sessions", sessions.len());
            for session in sessions {
                let project = session.project.map(|project| project.to_string());
                println!(
                    "  {:?} {} {:?} {} {} {}",
                    session.tool,
                    session.id,
                    session.state,
                    project.as_deref().unwrap_or("outside the code folder"),
                    if session.automated { "automated" } else { "" },
                    session.title.unwrap_or_default(),
                );
            }
        }
        Ok(answer) => println!("{answer:?}"),
        Err(e) => println!("failed: {e}"),
    }
    println!("in {:?}", start.elapsed());
}
