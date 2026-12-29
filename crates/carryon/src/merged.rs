//! One list out of every machine's: each session once, with where it is.

use carryon_core::{
    path::ProjectKey,
    session::{SessionId, Tool},
    sync::SessionState,
};
use carryon_helper::Listed;
use carryon_hosts::Connection;

/// A session, wherever it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Merged {
    pub tool: Tool,
    pub id: SessionId,
    /// `None` when it is outside the code folder, so it can't move.
    pub project: Option<ProjectKey>,
    /// What the machine with the latest work says about it.
    pub latest: Listed,
    /// The machines that have it. The vault isn't one of them.
    pub copies: Vec<(Connection, Listed)>,
    pub in_vault: bool,
}

pub(crate) type Key = (Tool, SessionId, Option<ProjectKey>);

/// Where the copy to continue is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Newest {
    /// Not in the vault yet, or not all of it.
    On(Connection),
    Vault,
    /// It was continued in more than one place, so the user has to choose.
    Conflict,
}

/// Whether a copy went its own way, but is the older one and is kept in the
/// vault, so that there is nothing left to choose.
pub(crate) fn is_settled(copy: &Listed) -> bool {
    copy.state == SessionState::Diverged && copy.apart.as_ref().is_some_and(|apart| apart.settled)
}

impl Merged {
    pub(crate) fn newest(&self) -> Newest {
        let is = |state| move |(_, copy): &&(Connection, Listed)| copy.state == state;
        let mut copies = self.copies.iter();
        if copies.any(|(_, copy)| copy.state == SessionState::Diverged && !is_settled(copy)) {
            return Newest::Conflict;
        }
        let mut ahead = self.copies.iter().filter(is(SessionState::ChangesToPush));
        match (ahead.next(), ahead.next()) {
            (Some(_), Some(_)) => return Newest::Conflict,
            (Some((on, _)), None) => return Newest::On(on.clone()),
            _ => {}
        }
        if self.in_vault {
            return Newest::Vault;
        }
        // Saving one makes the vault compare any others with it.
        let latest = self.copies.iter().max_by_key(|(_, copy)| copy.modified);
        latest.map_or(Newest::Vault, |(on, _)| Newest::On(on.clone()))
    }

    pub(crate) fn copy_on(&self, connection: &Connection) -> Option<&Listed> {
        let mut copies = self.copies.iter();
        copies
            .find(|(on, _)| on == connection)
            .map(|(_, copy)| copy)
    }

    /// Whether `connection` has all there is.
    pub(crate) fn is_current_on(&self, connection: &Connection) -> bool {
        match self.newest() {
            Newest::On(on) => on == *connection,
            Newest::Vault => self
                .copy_on(connection)
                .is_some_and(|copy| copy.state == SessionState::UpToDate),
            Newest::Conflict => false,
        }
    }

    /// When something was last said in the vault's copy, and its size, if that
    /// is known because another copy diverged from it.
    pub(crate) fn vaults_copy(&self) -> Option<(Option<u64>, u64)> {
        let mut apart = self.copies.iter().filter_map(|(_, c)| c.apart.as_ref());
        apart
            .next()
            .map(|apart| (apart.vault_said, apart.vault_size))
    }

    /// When something was last said in any of the copies of a conflict.
    pub(crate) fn last_said(&self) -> Option<u64> {
        let apart = self.copies.iter().filter_map(|(_, c)| c.apart.as_ref());
        apart
            .flat_map(|apart| [apart.said, apart.vault_said])
            .max()?
    }

    /// Whether there is something to save, and no choice to make first.
    pub(crate) fn is_unsaved(&self) -> bool {
        self.project.is_some() && matches!(self.newest(), Newest::On(_))
    }

    /// What tells it apart from the others.
    pub(crate) fn key(&self) -> Key {
        (self.tool, self.id.clone(), self.project.clone())
    }

    /// Why it isn't shown until asked, if it isn't.
    pub(crate) fn hidden(&self) -> Option<&'static str> {
        let archived = |(_, copy): &(Connection, Listed)| copy.archived;
        if !self.copies.is_empty() && self.copies.iter().all(archived) {
            Some("archived")
        } else if self.in_vault {
            // Someone cared to save it.
            None
        } else if self.latest.empty {
            Some("empty")
        } else {
            self.latest.automated.then_some("automated")
        }
    }

    /// Whether it has every word of `search`, which is in lower case, in its
    /// title, project, branch or program.
    pub(crate) fn matches(&self, search: &str) -> bool {
        let project = self.project.as_ref().map_or("", |project| project.path());
        let branch = self.latest.branch.as_deref().unwrap_or_default();
        let title = crate::session::display_title(&self.latest);
        let tool = crate::session::tool_name(self.tool);
        let text = format!("{title}\n{project}\n{branch}\n{tool}").to_lowercase();
        search.split_whitespace().all(|word| text.contains(word))
    }
}

/// Latest work first.
pub(crate) fn merge<'a>(
    lists: impl IntoIterator<Item = (&'a Connection, &'a [Listed])>,
) -> Vec<Merged> {
    let mut all: Vec<Merged> = Vec::new();
    let mut places = std::collections::HashMap::new();
    for (on, listed) in lists {
        for session in listed {
            let key = (session.tool, session.id.clone(), session.project.clone());
            let at = *places.entry(key).or_insert_with(|| {
                all.push(Merged {
                    tool: session.tool,
                    id: session.id.clone(),
                    project: session.project.clone(),
                    latest: session.clone(),
                    copies: Vec::new(),
                    in_vault: false,
                });
                all.len() - 1
            });
            let merged = &mut all[at];
            merged.in_vault |= session.state != SessionState::OnlyHere;
            // An older copy says the least about it, however new its file is.
            let rank = |session: &Listed| (!is_settled(session), session.modified);
            if rank(session) > rank(&merged.latest) {
                merged.latest = session.clone();
            }
            // Every machine lists what only the vault has.
            if session.state != SessionState::OnlyInVault {
                merged.copies.push((on.clone(), session.clone()));
            }
        }
    }
    all.sort_by_key(|session| std::cmp::Reverse(session.latest.modified));
    all
}

#[cfg(test)]
mod tests {
    use carryon_core::sync::Apart;

    use super::*;

    fn on(name: &str) -> Connection {
        Connection::ssh(name).unwrap()
    }

    fn listed(state: SessionState, modified: u64) -> Listed {
        Listed {
            tool: Tool::Claude,
            id: SessionId::new("0b5e3c0e-7a51-4a55-9d3b-0f6c1f3d2a10").unwrap(),
            project: Some(ProjectKey::new("code", "shop").unwrap()),
            path: None,
            title: Some("Add order totals".into()),
            modified,
            size: 1,
            in_git: None,
            automated: false,
            archived: false,
            empty: false,
            branch: Some("feat/42".into()),
            other_branch: None,
            apart: None,
            state,
        }
    }

    fn one(states: &[(&str, SessionState, u64)]) -> Merged {
        let lists: Vec<_> = states
            .iter()
            .map(|(name, state, modified)| (on(name), [listed(*state, *modified)]))
            .collect();
        let mut merged = merge(lists.iter().map(|(on, list)| (on, &list[..])));
        assert_eq!(merged.len(), 1);
        merged.remove(0)
    }

    #[test]
    fn a_session_is_listed_once_with_where_it_is() {
        use SessionState::{OnlyHere, OnlyInVault, UpToDate, UpdateAvailable};
        let new = one(&[("wsl", OnlyHere, 5)]);
        assert!(!new.in_vault);
        assert_eq!(new.newest(), Newest::On(on("wsl")));

        let saved = one(&[
            ("wsl", UpToDate, 5),
            ("mac", OnlyInVault, 5),
            ("pc", UpdateAvailable, 2),
        ]);
        assert!(saved.in_vault);
        assert_eq!(saved.newest(), Newest::Vault);
        assert_eq!(saved.copies.len(), 2);
        assert!(saved.is_current_on(&on("wsl")));
        assert!(!saved.is_current_on(&on("mac")));
        assert!(!saved.is_current_on(&on("pc")));
    }

    #[test]
    fn unsaved_work_is_the_newest_unless_two_have_some() {
        use SessionState::{ChangesToPush, Diverged, UpToDate};
        let ahead = one(&[("wsl", UpToDate, 5), ("mac", ChangesToPush, 9)]);
        assert_eq!(ahead.newest(), Newest::On(on("mac")));
        assert!(!ahead.is_current_on(&on("wsl")));
        let two = one(&[("wsl", ChangesToPush, 5), ("mac", ChangesToPush, 9)]);
        assert_eq!(two.newest(), Newest::Conflict);
        let split = one(&[("wsl", UpToDate, 5), ("mac", Diverged, 9)]);
        assert_eq!(split.newest(), Newest::Conflict);
    }

    #[test]
    fn an_older_copy_the_vault_has_is_no_conflict() {
        let copy = |said, vault_said, settled, modified| Listed {
            title: Some(format!("From {modified}")),
            apart: Some(Apart {
                said: Some(said),
                vault_said: Some(vault_said),
                vault_size: 7,
                settled,
            }),
            ..listed(SessionState::Diverged, modified)
        };
        let both = |older: Listed| {
            let current = listed(SessionState::UpToDate, 5);
            merge([(&on("wsl"), &[older][..]), (&on("pc"), &[current][..])]).remove(0)
        };
        let apart = both(copy(10, 20, false, 9));
        assert_eq!(apart.newest(), Newest::Conflict);
        assert_eq!(apart.last_said(), Some(20));
        assert_eq!(apart.vaults_copy(), Some((Some(20), 7)));

        let settled = both(copy(10, 20, true, 9));
        assert_eq!(settled.newest(), Newest::Vault);
        assert!(settled.is_current_on(&on("pc")));
        assert!(!settled.is_current_on(&on("wsl")));
        // Its file is newer, but what is in it isn't.
        assert_eq!(settled.latest.title.as_deref(), Some("Add order totals"));
    }

    #[test]
    fn clutter_is_hidden_and_what_was_saved_is_not() {
        use SessionState::{OnlyHere, UpToDate};
        let hidden = |state, change: fn(&mut Listed)| {
            let mut listed = listed(state, 5);
            change(&mut listed);
            merge([(&on("wsl"), &[listed][..])])[0].hidden()
        };
        assert_eq!(hidden(OnlyHere, |_| ()), None);
        assert_eq!(hidden(OnlyHere, |s| s.empty = true), Some("empty"));
        assert_eq!(hidden(OnlyHere, |s| s.automated = true), Some("automated"));
        assert_eq!(hidden(UpToDate, |s| s.automated = true), None);
        assert_eq!(hidden(UpToDate, |s| s.archived = true), Some("archived"));

        // Still used on another machine.
        let mut archived = listed(UpToDate, 5);
        archived.archived = true;
        let lists = [(on("wsl"), [archived]), (on("mac"), [listed(UpToDate, 5)])];
        let merged = merge(lists.iter().map(|(on, list)| (on, &list[..])));
        assert_eq!(merged[0].hidden(), None);
    }

    #[test]
    fn a_search_looks_at_the_title_project_and_branch() {
        let session = one(&[("wsl", SessionState::OnlyHere, 5)]);
        for search in ["", "order", "totals shop", "42", "claude"] {
            assert!(session.matches(search), "{search}");
        }
        assert!(!session.matches("order refunds"));
    }
}
