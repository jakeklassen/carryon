//! How one session is shown, and what can be done with it on a machine.

use std::time::{SystemTime, UNIX_EPOCH};

use carryon_core::{session::SessionId, sync::SessionState};
use carryon_helper::{Listed, OtherBranch, Task, protocol::Target};
use gpui_kit::{
    IntoElement, SharedString, Styled as _,
    component::{Icon, Sizable as _, Size, clipboard::Clipboard},
    rgb,
};

/// From Simple Icons (CC0), as is the colour.
const CLAUDE_ICON: &[u8] = include_bytes!("../assets/claude.svg");
const CLAUDE_COLOR: u32 = 0x00D9_7757;

pub(crate) fn claude_icon() -> Icon {
    Icon::default()
        .data(CLAUDE_ICON)
        .size_4()
        .text_color(rgb(CLAUDE_COLOR))
}

/// Copies the command that continues `session`, if it is there to continue.
pub(crate) fn copy_command(session: &Listed, windows: bool) -> Option<impl IntoElement + use<>> {
    // Not until a conflict is settled: which copy it continues may change.
    if session.state == SessionState::Diverged {
        return None;
    }
    let command = resume_command(session.path.as_deref()?, &session.id, windows);
    Some(
        Clipboard::new(SharedString::from(format!("resume-{}", session.id)))
            .with_size(Size::Medium)
            .tooltip("Copy the command that continues this session in a terminal")
            .accessibility_label("Copy command")
            .value(command),
    )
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
        label: "Use host's",
        explanation: "Saves this host's copy as the current one. The vault keeps the other",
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

/// What settles a session that has new work in more than one place, on a
/// machine with `session`.
pub(crate) fn ways_to_settle(session: &Listed) -> &'static [Action] {
    match session.state {
        SessionState::OnlyHere | SessionState::ChangesToPush => &[SAVE],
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
fn resume_command(path: &str, id: &SessionId, windows: bool) -> String {
    if windows {
        format!("cd '{}'; claude --resume {id}", path.replace('\'', "''"))
    } else {
        let path = path.replace('\'', r"'\''");
        format!("cd '{path}' && claude --resume {id}")
    }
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
            resume_command("/a/it's", &id, false),
            format!(r"cd '/a/it'\''s' && claude --resume {id}")
        );
        assert_eq!(
            resume_command(r"D:\it's", &id, true),
            format!(r"cd 'D:\it''s'; claude --resume {id}")
        );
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
