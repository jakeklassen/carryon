//! How one session is shown, and what can be done with it on a machine.

use std::time::{SystemTime, UNIX_EPOCH};

use carryon_core::{
    session::{SessionId, Tool},
    sync::SessionState,
};
use carryon_helper::{Listed, OtherBranch, Task, protocol::Target};
use gpui_kit::{
    IntoElement, SharedString, Styled as _,
    component::{Icon, Sizable as _, Size, clipboard::Clipboard},
    rgb,
};

/// From Simple Icons (CC0), as is the colour.
const CLAUDE_ICON: &[u8] = include_bytes!("../assets/claude.svg");
const CLAUDE_COLOR: u32 = 0x00D9_7757;
/// Also from Simple Icons, in the color of the text around it.
const CODEX_ICON: &[u8] = include_bytes!("../assets/codex.svg");

pub(crate) fn tool_icon(tool: Tool) -> Icon {
    let icon = Icon::default().size_4();
    match tool {
        Tool::Claude => icon.data(CLAUDE_ICON).text_color(rgb(CLAUDE_COLOR)),
        Tool::Codex => icon.data(CODEX_ICON),
    }
}

/// From Lucide (ISC).
const TRASH_ICON: &[u8] = include_bytes!("../assets/trash.svg");

const BRING_ICON: &[u8] = include_bytes!("../assets/monitor-down.svg");
const SEND_ICON: &[u8] = include_bytes!("../assets/send.svg");
const COMMAND_ICON: &[u8] = include_bytes!("../assets/square-terminal.svg");

pub(crate) fn trash_icon() -> Icon {
    Icon::default().data(TRASH_ICON)
}

pub(crate) fn bring_icon() -> Icon {
    Icon::default().data(BRING_ICON)
}

pub(crate) fn send_icon() -> Icon {
    Icon::default().data(SEND_ICON)
}

pub(crate) fn command_icon() -> Icon {
    Icon::default().data(COMMAND_ICON)
}

pub(crate) fn tool_name(tool: Tool) -> &'static str {
    match tool {
        Tool::Claude => "Claude Code",
        Tool::Codex => "Codex",
    }
}

/// The command that continues `session`, if it is there to continue.
pub(crate) fn continue_command(session: &Listed, windows: bool) -> Option<String> {
    // Not until a conflict is settled: which copy it continues may change.
    if session.state == SessionState::Diverged {
        return None;
    }
    let path = session.path.as_deref()?;
    Some(resume_command(session.tool, path, &session.id, windows))
}

/// Copies the command that deletes a session of Codex's, which also keeps
/// things about it in its own databases.
pub(crate) fn copy_codex_delete(id: &SessionId, on: &str) -> impl IntoElement + use<> {
    Clipboard::new(SharedString::from(format!("codex-delete-{on}-{id}")))
        .with_size(Size::Medium)
        .tooltip("Copy the command that deletes this session in a terminal")
        .accessibility_label("Copy command")
        .value(format!("codex delete {id}"))
}

/// Something the user can do with a session.
#[derive(Clone, Copy)]
pub(crate) struct Action {
    pub id: &'static str,
    pub label: &'static str,
    pub explanation: &'static str,
    /// Before the host's name.
    pub done: &'static str,
    /// Before the session's name.
    pub failed: &'static str,
    pub task: fn(Target) -> Task,
}

const SAVE: Action = Action {
    id: "save-from",
    label: "Save",
    explanation: "Saves this host's new work to the vault",
    done: "saved to the vault from",
    failed: "Couldn't save",
    task: Task::Push,
};
/// The choices for a session continued in two places. None loses anything.
const SETTLE: [Action; 3] = [
    Action {
        id: "keep-both",
        label: "Keep both",
        explanation: "This host gets the vault's copy, and its own becomes a new session",
        done: "both copies are now on",
        failed: "Couldn't settle",
        task: Task::KeepBoth,
    },
    Action {
        id: "use-hosts",
        label: "Use this",
        explanation: "Makes this the current copy. The vault keeps the other",
        done: "the current copy is now the one from",
        failed: "Couldn't settle",
        task: Task::UseThisHosts,
    },
    Action {
        id: "use-vaults",
        label: "Use vault's",
        explanation: "Replaces this host's copy, after saving it in the vault",
        done: "the vault's copy is now on",
        failed: "Couldn't settle",
        task: Task::UseTheVaults,
    },
];

/// For Codex, which would mix a replaced copy up with the old one.
const SETTLE_CODEX: [Action; 3] = [
    Action {
        explanation: "This host keeps its own copy, and the vault's becomes a new session here",
        ..SETTLE[0]
    },
    SETTLE[1],
    SET_ASIDE,
];

/// For an older copy that can't be replaced.
const SET_ASIDE: Action = Action {
    id: "set-aside",
    label: "Set aside",
    explanation: "Keeps this copy in the vault as an older one, and stops asking about it",
    done: "the vault keeps the older copy from",
    failed: "Couldn't settle",
    task: Task::SetAside,
};

impl Action {
    /// What to ask before settling with an older copy, and what to call that.
    /// `None` when it isn't older.
    pub(crate) fn warning(self, copy: &Listed, last: Option<u64>) -> Option<[&'static str; 2]> {
        let apart = copy.apart.as_ref()?;
        match self.id {
            "use-hosts" if apart.said < last => {
                Some(["Another copy is newer. Use this one anyway?", "Use older"])
            }
            "use-vaults" if apart.vault_said < apart.said => {
                Some(["This is newer than the vault's. Replace it?", "Use older"])
            }
            _ => None,
        }
    }
}

/// What settles a session that has new work in more than one place, on a
/// machine with `session`.
pub(crate) fn ways_to_settle(session: &Listed) -> &'static [Action] {
    match session.state {
        SessionState::OnlyHere | SessionState::ChangesToPush => &[SAVE],
        SessionState::Diverged if session.tool == Tool::Codex => match &session.apart {
            Some(apart) if apart.said <= apart.vault_said => &SETTLE_CODEX,
            // It isn't the older one, or its helper is too old to say.
            _ => &SETTLE_CODEX[..2],
        },
        SessionState::Diverged => &SETTLE,
        SessionState::OnlyInVault | SessionState::UpdateAvailable | SessionState::UpToDate => &[],
    }
}

pub(crate) fn display_title(session: &Listed) -> String {
    session.title.clone().unwrap_or_else(|| {
        let id = session.id.to_string();
        format!("Untitled {}", id.split('-').next().unwrap_or(&id))
    })
}

pub(crate) fn branch_warning(branches: &OtherBranch) -> String {
    let session = &branches.session;
    match &branches.here {
        Some(here) => format!("It was on branch {session}, but the project is on {here}"),
        None => format!("It was on branch {session}, but the project is on none"),
    }
}

/// For a POSIX shell, or for PowerShell.
fn resume_command(tool: Tool, path: &str, id: &SessionId, windows: bool) -> String {
    let (path, then) = if windows {
        (path.replace('\'', "''"), ";")
    } else {
        (path.replace('\'', r"'\''"), " &&")
    };
    let resume = match tool {
        Tool::Claude => format!("claude --resume {id}"),
        // It may have come from another kind of host, whose folder Codex would
        // refuse, so say which to use.
        Tool::Codex => format!("codex resume -C '{path}' {id}"),
    };
    format!("cd '{path}'{then} {resume}")
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

pub(crate) fn ago(seconds: u64) -> String {
    let (count, unit) = match seconds {
        0..60 => return "just now".into(),
        60..3600 => (seconds / 60, "minute"),
        3600..86400 => (seconds / 3600, "hour"),
        _ => (seconds / 86400, "day"),
    };
    let s = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{s} ago")
}

pub(crate) fn size(bytes: u64) -> String {
    match bytes {
        0..1_000_000 => format!("{} KB", bytes.div_ceil(1000)),
        1_000_000..1_000_000_000 => format!("{} MB", bytes / 1_000_000),
        _ => format!("{}.{} GB", bytes / 1_000_000_000, bytes / 100_000_000 % 10),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quote_in_a_path_stays_in_the_path() {
        let id = SessionId::new("0b5e3c0e-7a51-4a55-9d3b-0f6c1f3d2a10").unwrap();
        assert_eq!(
            resume_command(Tool::Claude, "/a/it's", &id, false),
            format!(r"cd '/a/it'\''s' && claude --resume {id}")
        );
        assert_eq!(
            resume_command(Tool::Claude, r"D:\it's", &id, true),
            format!(r"cd 'D:\it''s'; claude --resume {id}")
        );
        assert_eq!(
            resume_command(Tool::Codex, "/a/b", &id, false),
            format!("cd '/a/b' && codex resume -C '/a/b' {id}")
        );
    }

    #[test]
    fn a_codex_conflict_is_never_settled_by_replacing() {
        let ways = |tool| {
            let session = Listed {
                tool,
                id: SessionId::new("0b5e3c0e-7a51-4a55-9d3b-0f6c1f3d2a10").unwrap(),
                project: None,
                path: None,
                title: None,
                modified: 0,
                size: 1,
                in_git: None,
                automated: false,
                archived: false,
                empty: false,
                branch: None,
                other_branch: None,
                apart: None,
                state: SessionState::Diverged,
            };
            ways_to_settle(&session)
                .iter()
                .map(|way| way.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ways(Tool::Claude), ["keep-both", "use-hosts", "use-vaults"]);
        assert_eq!(ways(Tool::Codex), ["keep-both", "use-hosts"]);
    }

    #[test]
    fn times_and_sizes_read_naturally() {
        assert_eq!(ago(59), "just now");
        assert_eq!(ago(3700), "1 hour ago");
        assert_eq!(ago(3 * 86400), "3 days ago");
        assert_eq!(size(1), "1 KB");
        assert_eq!(size(344_000_000), "344 MB");
        assert_eq!(size(1_250_000_000), "1.2 GB");
    }
}
