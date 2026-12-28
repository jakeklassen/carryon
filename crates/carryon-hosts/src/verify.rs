//! Whether a host is ready to use, as a list of checks to show.

use std::{collections::HashMap, io, time::Duration};

use crate::{
    command::Output,
    helper::{HelperState, HelperStatus},
    host::{Connection, Host},
};

/// Long enough for a stopped WSL distro to start.
const LIMIT: Duration = Duration::from_secs(45);
/// Claude's own default, in days.
const DEFAULT_CLEANUP: u32 = 30;
const LOW_SPACE_KB: u64 = 10 * 1024 * 1024;

/// Where a vault is unless the user chooses another folder. `probe.sh` looks
/// for one there.
pub const DEFAULT_VAULT: &str = "~/carryon-vault";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Good,
    /// Usable, but worth knowing.
    Warning,
    Bad,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: &'static str,
    pub outcome: Outcome,
    pub detail: String,
    /// What to do about it.
    pub fix: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub checks: Vec<Check>,
    /// `None` where there is no need for one, or it couldn't be checked.
    pub helper: Option<HelperStatus>,
    /// Whether there is a vault in [`DEFAULT_VAULT`].
    pub has_vault: bool,
}

impl Report {
    /// The worst of the checks.
    pub fn outcome(&self) -> Outcome {
        let any = |outcome| self.checks.iter().any(|check| check.outcome == outcome);
        if self.checks.is_empty() || any(Outcome::Bad) {
            Outcome::Bad
        } else if any(Outcome::Warning) {
            Outcome::Warning
        } else {
            Outcome::Good
        }
    }

    fn add(&mut self, name: &'static str, outcome: Outcome, detail: impl Into<String>) {
        self.checks.push(Check {
            name,
            outcome,
            detail: detail.into(),
            fix: None,
        });
    }

    fn add_with_fix(
        &mut self,
        name: &'static str,
        outcome: Outcome,
        detail: impl Into<String>,
        fix: impl Into<String>,
    ) {
        self.add(name, outcome, detail);
        if let Some(check) = self.checks.last_mut() {
            check.fix = Some(fix.into());
        }
    }
}

type Facts = HashMap<String, String>;

/// Connects to `host` and checks it. Changes nothing there. Blocks for up to
/// 45 seconds.
pub fn verify(host: &Host) -> Report {
    let facts = if host.connection.has_shell() {
        let script = format!("code={}\n{}", quote(&host.code), include_str!("probe.sh"));
        run(&host.connection, &script)
    } else {
        Ok(windows::facts(&host.code))
    };
    describe(host, facts)
}

/// Checks that `path` on `host` can hold the vault, creating the folder.
pub fn verify_vault(host: &Host, path: &str) -> Report {
    let mut report = Report::default();
    if !host.connection.has_shell() {
        report.add_with_fix(
            "Vault folder",
            Outcome::Bad,
            "Windows can't hold the vault yet",
            "Choose a WSL or SSH host.",
        );
        return report;
    }
    let script = format!("vault={}\n{}", quote(path), include_str!("vault.sh"));
    match run(&host.connection, &script) {
        Err(problem) => report.checks.push(problem),
        Ok(facts) => {
            let folder = facts.get("vault").map_or(path, String::as_str);
            if facts.contains_key("writable") {
                report.add(
                    "Vault folder",
                    Outcome::Good,
                    format!("{folder} is writable"),
                );
            } else {
                report.add_with_fix(
                    "Vault folder",
                    Outcome::Bad,
                    format!("Can't write to {folder}"),
                    "Choose a folder your user owns.",
                );
            }
            add_space(&mut report, &facts);
        }
    }
    report
}

fn run(connection: &Connection, script: &str) -> Result<Facts, Check> {
    match connection.run_script(script, LIMIT) {
        Ok(output) => {
            let facts = parse(&output.stdout);
            if facts.contains_key("done") {
                Ok(with_settings(facts))
            } else {
                Err(explain(connection, &output))
            }
        }
        Err(e) => Err(cannot_connect(match e.kind() {
            io::ErrorKind::TimedOut => ("It took too long to answer".into(), None),
            io::ErrorKind::NotFound => ("The program to connect with isn't installed".into(), None),
            _ => (e.to_string(), None),
        })),
    }
}

fn parse(stdout: &str) -> Facts {
    stdout
        .lines()
        .filter_map(|line| {
            let (name, value) = line.strip_prefix("carryon\t")?.split_once('\t')?;
            Some((name.into(), value.trim().into()))
        })
        .collect()
}

/// Replaces the hex of Claude's settings with what the checks need.
fn with_settings(mut facts: Facts) -> Facts {
    if let Some(hex) = facts.remove("settings") {
        let bytes: Vec<_> = (0..hex.len())
            .step_by(2)
            .filter_map(|at| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok())
            .collect();
        read_settings(&mut facts, &bytes);
    }
    facts
}

fn read_settings(facts: &mut Facts, json: &[u8]) {
    match serde_json::from_slice::<serde_json::Value>(json) {
        Ok(settings) => {
            if let Some(days) = settings
                .get("cleanupPeriodDays")
                .and_then(serde_json::Value::as_u64)
            {
                facts.insert("cleanup".into(), days.to_string());
            }
        }
        Err(e) => {
            facts.insert("settings_problem".into(), e.to_string());
        }
    }
}

fn cannot_connect((detail, fix): (String, Option<String>)) -> Check {
    Check {
        name: "Connection",
        outcome: Outcome::Bad,
        detail,
        fix,
    }
}

/// Says what went wrong, from what `ssh` or `wsl.exe` printed.
fn explain(connection: &Connection, output: &Output) -> Check {
    let printed = output.stderr.trim();
    let has = |text| printed.contains(text);
    let sign_in = || Some(format!("Run `ssh {}` in a terminal", connection.name()));
    cannot_connect(if has("REMOTE HOST IDENTIFICATION HAS CHANGED") {
        (
            "Its host key has changed since you last connected".into(),
            Some("Make sure it is the same machine before you remove the old key.".into()),
        )
    } else if has("Host key verification failed") {
        (
            "You haven't accepted its host key yet".into(),
            sign_in().map(|run| run + " once and accept it."),
        )
    } else if has("Permission denied") {
        (
            "It didn't accept your SSH key".into(),
            sign_in().map(|run| run + " to see why. Carryon can't type a password."),
        )
    } else if has("Could not resolve hostname") {
        (
            "No machine with that name was found".into(),
            Some("Check the name, and that Tailscale or your VPN is on.".into()),
        )
    } else if output.stdout.contains("WSL_E_DISTRO_NOT_FOUND") {
        ("That distro is no longer installed".into(), None)
    } else if has("timed out") || has("refused") {
        (
            "It isn't answering".into(),
            Some("Check that it is awake and has an SSH server running.".into()),
        )
    } else {
        // wsl.exe prints its own errors as ordinary output.
        let last = [printed, output.stdout.trim()]
            .into_iter()
            .find_map(|text| text.lines().next_back());
        (last.unwrap_or("It closed the connection").into(), None)
    })
}

fn describe(host: &Host, facts: Result<Facts, Check>) -> Report {
    let mut report = Report::default();
    let facts = match facts {
        Ok(facts) => facts,
        Err(problem) => {
            report.checks.push(problem);
            return report;
        }
    };
    report.has_vault = facts.contains_key("vault_found");
    let get = |name| facts.get(name).map_or_default(String::as_str);

    let os = match get("os") {
        "Darwin" => "macOS",
        os => os,
    };
    report.add(
        "Connection",
        Outcome::Good,
        format!("{os}, {}", get("arch")),
    );

    match get("claude") {
        "" => report.add_with_fix(
            "Claude Code",
            Outcome::Warning,
            "Not found",
            "Install it to continue sessions here.",
        ),
        version => report.add(
            "Claude Code",
            Outcome::Good,
            version.trim_end_matches(" (Claude Code)"),
        ),
    }

    let sessions: usize = get("sessions").parse().unwrap_or(0);
    report.add(
        "Sessions",
        Outcome::Good,
        format!("{sessions} in {}", get("config")),
    );

    let days = get("cleanup").parse().unwrap_or(DEFAULT_CLEANUP);
    if let Some(problem) = facts.get("settings_problem") {
        report.add_with_fix(
            "Settings",
            Outcome::Bad,
            format!("Claude's settings.json is broken: {problem}"),
            "Fix it soon. Claude may ignore the whole file, including how long it keeps sessions.",
        );
    } else if days <= DEFAULT_CLEANUP {
        report.add_with_fix(
            "Cleanup",
            Outcome::Warning,
            format!("Claude deletes sessions here after {days} days"),
            "Set cleanupPeriodDays in Claude's settings.json to keep them longer.",
        );
    } else {
        report.add("Cleanup", Outcome::Good, format!("After {days} days"));
    }

    if host.connection != Connection::ThisMachine {
        let installed = facts.get("helper").map(String::as_str);
        let helper = HelperStatus::from_facts(get("os"), get("arch"), installed);
        add_helper(&mut report, helper);
    }

    if host.code.is_empty() {
        report.add_with_fix(
            "Code folder",
            Outcome::Warning,
            "Not chosen yet",
            "Choose the folder your projects are in.",
        );
    } else if facts.contains_key("code_exists") {
        report.add("Code folder", Outcome::Good, get("code"));
    } else {
        report.add_with_fix(
            "Code folder",
            Outcome::Bad,
            format!("{} doesn't exist", get("code")),
            format!("Create it, or change the code folder for {}.", host.name()),
        );
    }
    add_space(&mut report, &facts);
    report
}

fn add_helper(report: &mut Report, helper: HelperStatus) {
    const NAME: &str = "Helper";
    match helper.state {
        HelperState::Ready => report.add(NAME, Outcome::Good, "Installed"),
        HelperState::Outdated => {
            report.add(NAME, Outcome::Good, "Installed, with an update available");
        }
        HelperState::Missing if helper.target.is_none() => report.add_with_fix(
            NAME,
            Outcome::Warning,
            "Not available for this kind of machine yet",
            "This Carryon can't save or continue its sessions.",
        ),
        HelperState::Missing => report.add_with_fix(
            NAME,
            Outcome::Warning,
            "Not installed",
            "Carryon needs it to save and continue sessions here.",
        ),
        HelperState::TooOld => report.add_with_fix(
            NAME,
            Outcome::Warning,
            "Needs an update",
            "It is from an older Carryon.",
        ),
        HelperState::TooNew => report.add_with_fix(
            NAME,
            Outcome::Warning,
            "From a newer Carryon",
            "Update Carryon on this machine.",
        ),
    }
    report.helper = Some(helper);
}

fn add_space(report: &mut Report, facts: &Facts) {
    let Some(free) = facts.get("free_kb").and_then(|kb| kb.parse::<u64>().ok()) else {
        return;
    };
    let outcome = if free < LOW_SPACE_KB {
        Outcome::Warning
    } else {
        Outcome::Good
    };
    report.add("Free space", outcome, format!("{} GB", free / 1024 / 1024));
}

/// Quotes `text` as one word for a POSIX shell.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Windows itself has no POSIX shell to ask.
mod windows {
    use std::{env, fs, path::PathBuf, process::Command, time::Duration};

    use super::Facts;
    use crate::command;

    pub(super) fn facts(code: &str) -> Facts {
        let home = env::home_dir().unwrap_or_default();
        let config =
            env::var_os("CLAUDE_CONFIG_DIR").map_or_else(|| home.join(".claude"), PathBuf::from);
        let code = match code.strip_prefix('~') {
            Some(rest) => home.join(rest.trim_start_matches(['/', '\\'])),
            None => code.into(),
        };
        let mut facts = Facts::new();
        let mut say = |name: &str, value: String| facts.insert(name.into(), value);
        say("os", "Windows".into());
        say("arch", env::consts::ARCH.into());
        if let Some(version) = claude_version() {
            say("claude", version);
        }
        say(
            "sessions",
            count_sessions(&config.join("projects")).to_string(),
        );
        say("config", config.display().to_string());
        if code.is_dir() {
            say("code_exists", "yes".into());
        }
        say("code", code.display().to_string());
        if let Ok(json) = fs::read(config.join("settings.json")) {
            super::read_settings(&mut facts, &json);
        }
        facts
    }

    fn claude_version() -> Option<String> {
        // Through cmd, since it can be a .cmd file, which can't be started
        // directly.
        let mut claude = Command::new("cmd.exe");
        claude.args(["/d", "/c", "claude --version"]);
        let output = command::run(claude, "", Duration::from_secs(15)).ok()?;
        let line = output.stdout.lines().next()?.trim();
        (output.status.success() && !line.is_empty()).then(|| line.into())
    }

    fn count_sessions(projects: &std::path::Path) -> usize {
        let folders = fs::read_dir(projects).into_iter().flatten().flatten();
        folders
            .flat_map(|folder| fs::read_dir(folder.path()).into_iter().flatten().flatten())
            .filter(|file| file.path().extension().is_some_and(|e| e == "jsonl"))
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mini() -> Host {
        Host::new(Connection::ssh("mini").unwrap())
    }

    fn check<'a>(report: &'a Report, name: &str) -> &'a Check {
        report.checks.iter().find(|c| c.name == name).unwrap()
    }

    #[test]
    fn a_ready_host_is_good() {
        let facts = parse(
            "Welcome!\ncarryon\tos\tDarwin\ncarryon\tarch\tarm64\n\
             carryon\tclaude\t2.1.358 (Claude Code)\ncarryon\tsessions\t12\n\
             carryon\tcleanup\t365\ncarryon\tcode_exists\tyes\n\
             carryon\tfree_kb\t99999999\ncarryon\tdone\tyes\n",
        );
        let version = format!(
            "carryon-helper {} {} {}",
            carryon_helper::PROTOCOL,
            carryon_helper::VERSION,
            carryon_helper::BUILD
        );
        let facts = Facts::from_iter([("helper".into(), version)])
            .into_iter()
            .chain(facts)
            .collect();
        let report = describe(&mini(), Ok(facts));
        assert_eq!(report.outcome(), Outcome::Good, "{report:?}");
        assert_eq!(check(&report, "Connection").detail, "macOS, arm64");
        assert_eq!(check(&report, "Claude Code").detail, "2.1.358");
    }

    #[test]
    fn a_folder_not_chosen_yet_is_not_an_error() {
        let mut host = mini();
        host.code.clear();
        let report = describe(&host, Ok(parse("carryon\tcode\t\n")));
        let check = check(&report, "Code folder");
        assert_eq!(
            (check.outcome, &*check.detail),
            (Outcome::Warning, "Not chosen yet")
        );
    }

    #[test]
    fn claudes_default_cleanup_is_a_warning() {
        let facts = parse("carryon\tcleanup\t\ncarryon\tcode_exists\tyes\n");
        let report = describe(&mini(), Ok(facts));
        assert_eq!(check(&report, "Cleanup").outcome, Outcome::Warning);
        assert_eq!(report.outcome(), Outcome::Warning);
    }

    #[test]
    fn broken_settings_are_a_problem_even_with_the_right_number() {
        let settings = |json: &str| {
            let hex = json
                .bytes()
                .fold(String::new(), |hex, byte| format!("{hex}{byte:02x}"));
            let facts = parse(&format!("carryon\tsettings\t{hex}\n"));
            describe(&mini(), Ok(with_settings(facts)))
        };
        let good = settings("{\"cleanupPeriodDays\": 3650\n}");
        assert_eq!(check(&good, "Cleanup").detail, "After 3650 days");
        let broken = settings("{\"cleanupPeriodDays\": 3650,\n}");
        assert_eq!(check(&broken, "Settings").outcome, Outcome::Bad);
        assert!(!broken.checks.iter().any(|c| c.name == "Cleanup"));
    }

    #[test]
    fn ssh_problems_come_with_a_fix() {
        for (stderr, detail) in [
            ("Host key verification failed.", "accepted its host key"),
            (
                "you@mini: Permission denied (publickey).",
                "accept your SSH key",
            ),
            ("ssh: Could not resolve hostname mini", "No machine"),
            (
                "ssh: connect to host mini port 22: Connection timed out",
                "answering",
            ),
        ] {
            let output = Output {
                status: std::process::ExitStatus::default(),
                stdout: String::new(),
                stderr: stderr.into(),
            };
            let check = explain(&mini().connection, &output);
            assert!(check.detail.contains(detail), "{check:?}");
            assert!(check.fix.is_some());
        }
    }

    #[test]
    fn paths_are_quoted() {
        assert_eq!(quote("~/it's $HOME"), r"'~/it'\''s $HOME'");
    }
}
