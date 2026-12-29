//! The Sessions page: every machine's sessions, by project or in one list,
//! and the buttons that take one to any of them.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use carryon_core::{
    path::ProjectKey,
    session::{SessionId, Tool},
    sync::SessionState,
};
use carryon_helper::{
    Answer, Listed, OtherBranch, Task,
    protocol::{Place, Target},
};
use carryon_hosts::{Config, Connection, Host, SyncError, VaultPlace};
use gpui_kit::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Div, Entity, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, Role, ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
    UniformListScrollHandle, Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        input::{InputEvent, InputState},
        progress::Progress,
        scroll::ScrollableElement as _,
        tooltip::Tooltip,
    },
    div,
    prelude::FluentBuilder as _,
    px, uniform_list,
};

use crate::{
    backend::Backend,
    merged::{Key, Merged, Newest, is_settled, merge},
    session::{
        Action, ago, branch_warning, bring_icon, command_icon, continue_command, copy_codex_delete,
        display_title, now, send_icon, size, tool_icon, tool_name, trash_icon, ways_to_settle,
    },
    ui::{field, note_text, status_line, title},
};

/// What a machine said it has, or said the last time it answered.
#[derive(Default)]
struct Listing {
    latest: usize,
    running: bool,
    problem: Option<String>,
    sessions: Option<Vec<Listed>>,
}

/// What is known about a project's folder on a machine.
enum Looked {
    Looking,
    At(Place),
    Failed(String),
    /// Its helper is too old to say. Trying is safe.
    Unknown,
}

/// A line of the list. All are the same height, so only those on screen are
/// drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    /// A project's folder, by its position in `folders`.
    Folder(usize),
    /// Shows the rest of that folder's sessions, or only the latest again.
    More(usize),
    /// By position in `found`.
    Session(usize),
    /// The vault, under the open session.
    Vault(usize),
    /// A machine, by position in `hosts`, under the open session.
    Machine(usize, usize),
    /// A machine that has the session, to delete it from.
    Delete(usize, usize),
}

/// A project, with its sessions from every machine.
struct Folder {
    /// `None` for the sessions outside the code folder.
    project: Option<ProjectKey>,
    sessions: usize,
    /// When the latest of them was used.
    modified: u64,
    open: bool,
    /// Whether more than the latest are shown.
    all: bool,
}

/// How many of a folder's sessions are shown at first.
const LATEST: usize = 5;

/// How much further in sessions are when they are in folders.
const INDENT: f32 = 56.;

/// The room a checkbox takes, with the space after it.
const CHECK: f32 = 28.;

/// How long a copied command's button shows that it was copied.
const COPIED_FOR: Duration = Duration::from_secs(2);

/// How long a list is good for when the user comes back to the window.
const STALE_AFTER: Duration = Duration::from_secs(30);

/// Tall enough for two lines and a button.
const ROW: f32 = 52.;

/// How often the progress bar moves.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);

/// How many bytes are copied, and out of how many, written while they are.
#[derive(Default)]
struct Copied(Mutex<(u64, u64)>);

impl Copied {
    fn set(&self, done: u64, total: u64) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = (done, total);
    }

    fn get(&self) -> (u64, u64) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Something the user asked for, which can take two steps.
struct Job {
    id: SessionId,
    name: String,
    save_from: Option<Host>,
    send_to: Option<Host>,
    /// How to bring it there.
    bring: fn(Target) -> Task,
    target: Target,
    advice: String,
}

/// How far saving the picked sessions is.
struct Saving {
    at: usize,
    of: usize,
    /// Whether to stop after the current one.
    stopping: bool,
}

pub(crate) struct Sessions {
    backend: Arc<dyn Backend>,
    hosts: Vec<Host>,
    vault: Option<VaultPlace>,
    /// In the order of `hosts`.
    listings: Vec<Listing>,
    /// When every machine was last asked.
    asked: Option<Instant>,
    /// Goes up when the settings change, so late answers are ignored.
    settings: usize,
    /// Latest first, or by folder.
    found: Vec<Merged>,
    rows: Vec<Row>,
    /// The one with the latest session first. Empty when `by_folder` is off.
    folders: Vec<Folder>,
    by_folder: bool,
    closed: HashSet<Option<ProjectKey>>,
    /// The folders that show all their sessions.
    full: HashSet<Option<ProjectKey>>,
    /// The session whose machines are shown.
    open: Option<SessionId>,
    /// Whether they are shown to delete it from, and not to send it to.
    deleting: bool,
    looked: Vec<(Connection, ProjectKey, Looked)>,
    /// Only sessions on this machine.
    only: Option<Connection>,
    /// How many sessions are archived, empty or automated.
    hidden: usize,
    show_hidden: bool,
    search: Entity<InputState>,
    scroll: UniformListScrollHandle,
    /// What is being done, and with which session. One at a time.
    working: Option<(SessionId, String)>,
    copied: Arc<Copied>,
    /// The sessions picked to save. They stay picked while others are searched
    /// for.
    picked: HashSet<Key>,
    /// Those of them that can be saved now.
    chosen: Vec<Merged>,
    saving: Option<Saving>,
    /// Settling with an older copy, once the user confirms it.
    unsure: Option<(SessionId, Connection, Action)>,
    /// The button whose command was just copied.
    command_copied: Option<String>,
    /// How the last thing went, and whether it worked.
    outcome: Option<(String, bool)>,
}

impl Sessions {
    pub(crate) fn new(
        backend: Arc<dyn Backend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search every machine by title, project or branch")
        });
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                this.arrange(cx);
            }
        })
        .detach();
        Self {
            backend,
            hosts: Vec::new(),
            vault: None,
            listings: Vec::new(),
            asked: None,
            settings: 0,
            found: Vec::new(),
            rows: Vec::new(),
            folders: Vec::new(),
            by_folder: true,
            closed: HashSet::new(),
            full: HashSet::new(),
            open: None,
            deleting: false,
            looked: Vec::new(),
            only: None,
            hidden: 0,
            show_hidden: false,
            search,
            scroll: UniformListScrollHandle::new(),
            working: None,
            copied: Arc::default(),
            picked: HashSet::new(),
            chosen: Vec::new(),
            saving: None,
            unsure: None,
            command_copied: None,
            outcome: None,
        }
    }

    /// Called when the page is shown: takes the settings as they are now, and
    /// asks every machine again.
    pub(crate) fn open(&mut self, config: &Config, cx: &mut Context<Self>) {
        if self.vault != config.vault || self.hosts != config.hosts {
            self.settings += 1;
            self.hosts.clone_from(&config.hosts);
            self.vault.clone_from(&config.vault);
            self.listings = self.hosts.iter().map(|_| Listing::default()).collect();
            let only = self.only.take();
            self.only = only.filter(|only| self.hosts.iter().any(|h| h.connection == *only));
        }
        self.refresh(cx);
    }

    /// Whether something is being saved, sent or settled.
    pub(crate) fn is_working(&self) -> bool {
        self.working.is_some()
    }

    /// Called when the user comes back to the window: another machine may have
    /// saved something since. Leaves alone what is asleep.
    pub(crate) fn come_back(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let reading = self.listings.iter().any(|listing| listing.running);
        let stale = self
            .asked
            .is_none_or(|asked| now.duration_since(asked) >= STALE_AFTER);
        if stale && !reading && self.working.is_none() {
            self.ask(false, cx);
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.looked.clear();
        self.ask(true, cx);
    }

    /// Asks every machine for its sessions, or only those that are awake.
    fn ask(&mut self, wake: bool, cx: &mut Context<Self>) {
        let Some(vault) = self.vault.clone() else {
            return;
        };
        self.asked = Some(cx.background_executor().now());
        for (at, host) in self.hosts.iter().cloned().enumerate() {
            let listing = &mut self.listings[at];
            listing.latest += 1;
            listing.running = true;
            let (number, settings) = (listing.latest, self.settings);
            let (backend, vault) = (self.backend.clone(), vault.clone());
            let reading = cx.background_executor().spawn(async move {
                let awake = |on| wake || backend.is_awake(on);
                (awake(&host.connection) && awake(&vault.host))
                    .then(|| backend.sync(&host, &vault, Task::List, &|_, _| {}))
            });
            cx.spawn(async move |this, cx| {
                let result = reading.await;
                let _ = this.update(cx, |this, cx| {
                    if this.settings != settings || this.listings[at].latest != number {
                        return;
                    }
                    let listing = &mut this.listings[at];
                    listing.running = false;
                    let Some(result) = result else {
                        cx.notify();
                        return;
                    };
                    listing.problem = match result {
                        Ok(Answer::Sessions(sessions)) => {
                            listing.sessions = Some(sessions);
                            None
                        }
                        Ok(other) => Some(format!("unexpected answer: {other:?}")),
                        Err(e) => Some(e.to_string()),
                    };
                    this.arrange(cx);
                });
            })
            .detach();
        }
        self.arrange(cx);
    }

    /// Works out the lines to show.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        let search = self.search.read(cx).value().trim().to_lowercase();
        let lists = self.hosts.iter().zip(&self.listings);
        let all =
            merge(lists.filter_map(|(host, listing)| {
                Some((&host.connection, listing.sessions.as_deref()?))
            }));
        let picked = all.iter().filter(|session| {
            session.is_unsaved()
                && (self.show_hidden || session.hidden().is_none())
                && self.picked.contains(&session.key())
        });
        self.chosen = picked.cloned().collect();
        let only = self.only.as_ref();
        self.hidden = 0;
        self.found = all
            .into_iter()
            .filter(|session| only.is_none_or(|only| session.copy_on(only).is_some()))
            .filter(|session| session.matches(&search))
            .filter(|session| {
                let hidden = session.hidden().is_some();
                self.hidden += usize::from(hidden);
                !hidden || self.show_hidden
            })
            .collect();
        self.folders.clear();
        if self.by_folder {
            // What was searched for shouldn't stay hidden.
            self.folders = into_folders(&mut self.found);
            for folder in &mut self.folders {
                folder.open = !search.is_empty() || !self.closed.contains(&folder.project);
                folder.all = !search.is_empty() || self.full.contains(&folder.project);
            }
        }
        self.rows.clear();
        let mut look_for = None;
        // Which sessions to show, each folder's after the folder itself.
        let mut lines = Vec::new();
        let mut first = 0;
        for (at, folder) in self.folders.iter().enumerate() {
            lines.push(Row::Folder(at));
            if folder.open {
                let shown = if folder.has_more() && !folder.all {
                    LATEST
                } else {
                    folder.sessions
                };
                lines.extend((first..first + shown).map(Row::Session));
                if folder.has_more() && search.is_empty() {
                    lines.push(Row::More(at));
                }
            }
            first += folder.sessions;
        }
        if !self.by_folder {
            lines.extend((0..self.found.len()).map(Row::Session));
        }
        for line in lines {
            self.rows.push(line);
            let Row::Session(at) = line else { continue };
            let session = &self.found[at];
            if self.open.as_ref() != Some(&session.id) {
                continue;
            }
            if self.deleting {
                let machines = self.hosts.iter().enumerate();
                self.rows.extend(
                    machines
                        .filter(|(_, host)| session.copy_on(&host.connection).is_some())
                        .map(|(host, _)| Row::Delete(at, host)),
                );
            } else if session.project.is_some() {
                self.rows.push(Row::Vault(at));
                let machines = 0..self.hosts.len();
                self.rows
                    .extend(machines.map(|host| Row::Machine(at, host)));
                look_for = Some(session.clone());
            }
        }
        if let Some(session) = look_for {
            self.look(&session, cx);
        }
        cx.notify();
    }

    /// Asks the machines without the latest copy whether it could go there.
    fn look(&mut self, session: &Merged, cx: &mut Context<Self>) {
        let (Some(project), Some(vault)) = (&session.project, &self.vault) else {
            return;
        };
        for host in &self.hosts {
            let connection = &host.connection;
            let known = self
                .looked
                .iter()
                .any(|(c, p, _)| c == connection && p == project);
            if known || session.is_current_on(connection) {
                continue;
            }
            self.looked
                .push((connection.clone(), project.clone(), Looked::Looking));
            let looking = cx.background_executor().spawn({
                let (backend, host, vault) = (self.backend.clone(), host.clone(), vault.clone());
                let task = Task::Look(project.clone());
                async move { backend.sync(&host, &vault, task, &|_, _| {}) }
            });
            let (connection, project) = (connection.clone(), project.clone());
            cx.spawn(async move |this, cx| {
                let result = looking.await;
                let _ = this.update(cx, |this, cx| {
                    let mut looked = this.looked.iter_mut();
                    let entry = looked.find(|(c, p, _)| *c == connection && *p == project);
                    // Forgotten by a refresh, which asks again.
                    let Some((_, _, looked)) = entry else {
                        return;
                    };
                    *looked = match result {
                        Ok(Answer::Place(place)) => Looked::At(place),
                        Err(SyncError::Lost { reason, .. })
                            if reason.contains("unknown variant") =>
                        {
                            Looked::Unknown
                        }
                        Ok(_) => Looked::Unknown,
                        Err(e) => Looked::Failed(e.to_string()),
                    };
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn looked(&self, connection: &Connection, session: &Merged) -> Option<&Looked> {
        let project = session.project.as_ref()?;
        let mut looked = self.looked.iter();
        let (_, _, looked) = looked.find(|(c, p, _)| c == connection && p == project)?;
        Some(looked)
    }

    fn host(&self, connection: &Connection) -> Option<&Host> {
        self.hosts.iter().find(|h| h.connection == *connection)
    }

    fn toggle(&mut self, id: &SessionId, deleting: bool, cx: &mut Context<Self>) {
        let shown = self.open.as_ref() == Some(id) && self.deleting == deleting;
        self.open = (!shown).then(|| id.clone());
        self.deleting = deleting;
        self.unsure = None;
        self.arrange(cx);
    }

    /// Saves the session's latest work if the vault doesn't have it, then
    /// brings it to `to`, if anywhere.
    fn send(&mut self, session: &Merged, to: Option<&Connection>, cx: &mut Context<Self>) {
        let Some(project) = session.project.clone() else {
            return;
        };
        let save_from = match session.newest() {
            Newest::Conflict => return,
            Newest::Vault => None,
            Newest::On(on) => self.host(&on).cloned(),
        };
        let send_to = to.and_then(|to| self.host(to)).cloned();
        let settled = to
            .and_then(|to| session.copy_on(to))
            .is_some_and(is_settled);
        let warning = to.and_then(|to| self.other_branch(to, session));
        let advice = warning.map_or_default(|branches| {
            let warning = branch_warning(&branches);
            format!(" {warning}. Switch branches before you continue it.")
        });
        let job = Job {
            id: session.id.clone(),
            name: display_title(&session.latest),
            save_from,
            send_to,
            // The older copy there isn't the start of this one.
            bring: if settled {
                Task::UseTheVaults
            } else {
                Task::Pull
            },
            target: Target {
                tool: session.tool,
                project,
                session: session.id.clone(),
            },
            advice,
        };
        self.start(job, cx);
    }

    fn start(&mut self, job: Job, cx: &mut Context<Self>) {
        let Some(vault) = self.vault.clone().filter(|_| self.working.is_none()) else {
            return;
        };
        self.outcome = None;
        // Before the first step says more, so a second click does nothing.
        self.working = Some((job.id.clone(), "Working".into()));
        let backend = self.backend.clone();
        self.copied = Arc::default();
        let copied = self.copied.clone();
        Self::show_progress(cx);
        cx.spawn(async move |this, cx| {
            let run = |host: Host, task: Task| {
                let (backend, vault) = (backend.clone(), vault.clone());
                let copied = copied.clone();
                copied.set(0, 0);
                cx.background_executor().spawn(async move {
                    backend.sync(&host, &vault, task, &|done, total| copied.set(done, total))
                })
            };
            let say = |text: String| {
                let id = job.id.clone();
                let _ = this.update(&mut cx.clone(), |this, cx| {
                    this.working = Some((id, text));
                    cx.notify();
                });
            };
            let name = &job.name;
            let mut saved = false;
            let mut outcome = None;
            if let Some(from) = job.save_from {
                say("Saving to the vault".into());
                let place = place_name(&from.connection).to_string();
                match run(from, Task::Push(job.target.clone())).await {
                    Ok(_) => saved = true,
                    Err(e) => {
                        let e = explain(&e, job.target.tool);
                        let text = format!("Couldn't save “{name}” from {place}: {e}.");
                        outcome = Some((text, false));
                    }
                }
            }
            if let (Some(to), None) = (job.send_to, &outcome) {
                let place = place_name(&to.connection).to_string();
                say(format!("Sending to {place}"));
                let tool = job.target.tool;
                let sent = run(to, (job.bring)(job.target)).await;
                outcome = Some(match sent.map_err(|e| explain(&e, tool)) {
                    Ok(_) => (
                        format!("“{name}” is ready to continue on {place}.{}", job.advice),
                        true,
                    ),
                    Err(e) if saved => (
                        format!("“{name}” is saved in the vault, but couldn't go to {place}: {e}."),
                        false,
                    ),
                    Err(e) => (format!("Couldn't send “{name}” to {place}: {e}."), false),
                });
            }
            let outcome =
                outcome.unwrap_or_else(|| (format!("“{name}” is saved in the vault."), true));
            let _ = this.update(cx, |this, cx| {
                this.working = None;
                this.outcome = Some(outcome);
                this.refresh(cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Picks these to save, or none of them if all are picked.
    fn pick(&mut self, sessions: Vec<Key>, cx: &mut Context<Self>) {
        if sessions.iter().all(|key| self.picked.contains(key)) {
            for key in &sessions {
                self.picked.remove(key);
            }
        } else {
            self.picked.extend(sessions);
        }
        self.arrange(cx);
    }

    /// Saves the picked sessions one after the other. One that fails stays
    /// picked, and doesn't stop the rest.
    fn save_picked(&mut self, cx: &mut Context<Self>) {
        let Some(vault) = self.vault.clone().filter(|_| self.working.is_none()) else {
            return;
        };
        let jobs: Vec<_> = self
            .chosen
            .iter()
            .filter_map(|session| {
                let Newest::On(on) = session.newest() else {
                    return None;
                };
                let target = Target {
                    tool: session.tool,
                    project: session.project.clone()?,
                    session: session.id.clone(),
                };
                let host = self.host(&on)?.clone();
                Some((session.key(), display_title(&session.latest), host, target))
            })
            .collect();
        let Some((_, _, _, first)) = jobs.first() else {
            return;
        };
        self.outcome = None;
        self.working = Some((first.session.clone(), "Saving to the vault".into()));
        let of = jobs.len();
        self.saving = Some(Saving {
            at: 1,
            of,
            stopping: false,
        });
        self.copied = Arc::default();
        let (backend, copied) = (self.backend.clone(), self.copied.clone());
        Self::show_progress(cx);
        cx.spawn(async move |this, cx| {
            let mut saved = 0;
            let mut problems = Vec::new();
            for (at, (key, name, host, target)) in jobs.into_iter().enumerate() {
                let going = this.update(cx, |this, cx| {
                    let saving = this.saving.as_mut().filter(|saving| !saving.stopping)?;
                    saving.at = at + 1;
                    this.working = Some((target.session.clone(), "Saving to the vault".into()));
                    cx.notify();
                    Some(())
                });
                if !matches!(going, Ok(Some(()))) {
                    break;
                }
                copied.set(0, 0);
                let place = place_name(&host.connection).to_string();
                let tool = target.tool;
                let pushing = cx.background_executor().spawn({
                    let (backend, vault, copied) = (backend.clone(), vault.clone(), copied.clone());
                    async move {
                        backend.sync(&host, &vault, Task::Push(target), &|done, total| {
                            copied.set(done, total);
                        })
                    }
                });
                match pushing.await {
                    Ok(_) => {
                        saved += 1;
                        let _ = this.update(cx, |this, _| this.picked.remove(&key));
                    }
                    Err(e) => {
                        let e = explain(&e, tool);
                        problems.push(format!("Couldn't save “{name}” from {place}: {e}."));
                    }
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.working = None;
                this.saving = None;
                this.outcome = Some(saved_outcome(saved, of, &problems));
                this.refresh(cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Copies the command that continues a session, and shows that it did.
    fn command_button(&self, id: String, command: String, cx: &mut Context<Self>) -> Button {
        let copied = self.command_copied.as_ref() == Some(&id);
        let (icon, tooltip) = if copied {
            (Icon::new(IconName::Check), "Copied. Paste it in a terminal")
        } else {
            let tooltip = "Copy the command that continues this session in a terminal";
            (command_icon(), tooltip)
        };
        Button::new(SharedString::from(id.clone()))
            .icon(icon)
            .ghost()
            .tooltip(tooltip)
            .accessibility_label("Copy command")
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                this.command_copied = Some(id.clone());
                let id = id.clone();
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(COPIED_FOR).await;
                    let _ = this.update(cx, |this, cx| {
                        if this.command_copied.as_ref() == Some(&id) {
                            this.command_copied = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
                cx.notify();
            }))
    }

    /// Draws again while something is copied, to move the bar.
    fn show_progress(cx: &mut Context<Self>) {
        let mut shown = (0, 0);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PROGRESS_EVERY).await;
                let going = this.update(cx, |this, cx| {
                    let copied = this.copied.get();
                    if copied != shown {
                        shown = copied;
                        cx.notify();
                    }
                    this.working.is_some()
                });
                if !going.unwrap_or_default() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Does one of the things that settle a conflict.
    fn settle(
        &mut self,
        session: &Merged,
        on: &Connection,
        action: Action,
        cx: &mut Context<Self>,
    ) {
        let (Some(host), Some(vault), Some(project), None) = (
            self.host(on).cloned(),
            self.vault.clone(),
            session.project.clone(),
            &self.working,
        ) else {
            return;
        };
        self.unsure = None;
        self.working = Some((session.id.clone(), "Working".into()));
        self.outcome = None;
        let name = display_title(&session.latest);
        let place = place_name(on).to_string();
        let task = (action.task)(Target {
            tool: session.tool,
            project,
            session: session.id.clone(),
        });
        let backend = self.backend.clone();
        let doing = cx
            .background_executor()
            .spawn(async move { backend.sync(&host, &vault, task, &|_, _| {}) });
        cx.spawn(async move |this, cx| {
            let result = doing.await;
            let _ = this.update(cx, |this, cx| {
                this.working = None;
                this.outcome = Some(match result {
                    Ok(_) => (format!("“{name}”: {} {place}.", action.done), true),
                    Err(e) => (
                        format!("{} “{name}” on {place}: {e}.", action.failed),
                        false,
                    ),
                });
                this.refresh(cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Deletes the session from `on`, and only there.
    fn delete(&mut self, session: &Merged, on: &Connection, cx: &mut Context<Self>) {
        let (Some(host), Some(vault), Some(copy), None) = (
            self.host(on).cloned(),
            self.vault.clone(),
            session.copy_on(on),
            &self.working,
        ) else {
            return;
        };
        let task = Task::Delete {
            session: session.id.clone(),
            project: session.project.clone(),
            modified: copy.modified,
        };
        let name = display_title(&session.latest);
        let place = place_name(on).to_string();
        self.working = Some((session.id.clone(), format!("Deleting from {place}")));
        self.copied = Arc::default();
        self.outcome = None;
        self.open = None;
        let backend = self.backend.clone();
        let doing = cx
            .background_executor()
            .spawn(async move { backend.sync(&host, &vault, task, &|_, _| {}) });
        cx.spawn(async move |this, cx| {
            let result = doing.await;
            let _ = this.update(cx, |this, cx| {
                this.working = None;
                this.outcome = Some(match result {
                    Ok(_) => (format!("“{name}” is deleted from {place}."), true),
                    Err(e) => {
                        let mut problem = e.to_string();
                        if problem.contains("unknown variant") {
                            problem = "its helper is too old for that. Open it under Hosts to \
                                       update it"
                                .into();
                        }
                        (
                            format!("Couldn't delete “{name}” from {place}: {problem}."),
                            false,
                        )
                    }
                });
                this.refresh(cx);
            });
        })
        .detach();
        self.arrange(cx);
    }

    /// Set when the project on that machine is on another branch than the
    /// session was.
    fn other_branch(&self, on: &Connection, session: &Merged) -> Option<OtherBranch> {
        let Some(Looked::At(place)) = self.looked(on, session) else {
            return None;
        };
        let was = session.latest.branch.clone()?;
        let here = place.branch.clone()?;
        (was != here).then_some(OtherBranch {
            session: was,
            here: Some(here),
        })
    }

    fn filters(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let choice = |id: String, label: String, only: Option<Connection>| {
            Button::new(SharedString::from(id))
                .label(label)
                .small()
                .ghost()
                .selected(self.only == only)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.only.clone_from(&only);
                    this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                    this.arrange(cx);
                }))
        };
        let machines = self.hosts.iter().map(|host| {
            choice(
                format!("only-{}", host.name()),
                capitalized(place_name(&host.connection)),
                Some(host.connection.clone()),
            )
        });
        let machines: Vec<_> = machines.collect();
        div()
            .flex()
            .flex_wrap()
            .gap_1()
            .child(choice("only-all".into(), "All machines".into(), None))
            .children(machines)
    }

    /// Switches between folders and one list, and opens or closes them all.
    fn layout_buttons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let searching = !self.search.read(cx).value().trim().is_empty();
        let any_open = self.folders.iter().any(|folder| folder.open);
        let folders = self.by_folder && !searching && !self.folders.is_empty();
        div()
            .flex()
            .flex_none()
            .gap_1()
            .when(folders, |row| {
                row.child(
                    Button::new("toggle-folders")
                        .label(if any_open { "Close all" } else { "Open all" })
                        .small()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.closed.clear();
                            if any_open {
                                let all = this.folders.iter().map(|f| f.project.clone());
                                this.closed.extend(all);
                            }
                            this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                            this.arrange(cx);
                        })),
                )
            })
            .child(
                Button::new("by-folder")
                    .label("Folders")
                    .icon(IconName::Folder)
                    .small()
                    .ghost()
                    .selected(self.by_folder)
                    .tooltip("Groups the sessions by project. Without it, the latest come first")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.by_folder = !this.by_folder;
                        this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                        this.arrange(cx);
                    })),
            )
    }

    fn hidden_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        (self.hidden > 0).then(|| {
            let label = if self.show_hidden {
                format!("Hide {} again", self.hidden)
            } else {
                format!("Show {} hidden", self.hidden)
            };
            Button::new("toggle-hidden")
                .label(label)
                .small()
                .ghost()
                .tooltip(
                    "Archived in Claude, or not in the vault and either empty or run by a \
                     script with claude -p or codex exec",
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_hidden = !this.show_hidden;
                    this.arrange(cx);
                }))
        })
    }

    /// The machines that couldn't be read. Not in the way of the others.
    fn problems(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let mut problems = Vec::new();
        for (host, listing) in self.hosts.iter().zip(&self.listings) {
            let Some(problem) = &listing.problem else {
                continue;
            };
            let old = if listing.sessions.is_some() {
                " Showing what was there before."
            } else {
                ""
            };
            let name = capitalized(place_name(&host.connection));
            problems.push(
                div()
                    .id(SharedString::from(format!("unread-{}", host.name())))
                    .test_support()
                    .text_sm()
                    .text_color(cx.theme().warning)
                    .child(format!("Couldn't read {name}: {problem}.{old}"))
                    .into_any_element(),
            );
        }
        problems
    }

    fn row(&self, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let line = div()
            .h(px(ROW))
            .w_full()
            .flex()
            .items_center()
            .gap_3()
            .pl_3()
            // Clear of the scrollbar.
            .pr_5()
            .text_sm()
            .border_b_1()
            .border_color(cx.theme().border);
        match row {
            Row::Folder(at) => match self.folders.get(at) {
                Some(folder) => {
                    let before = self.folders[..at].iter().map(|f| f.sessions).sum();
                    let sessions = self.found.iter().skip(before).take(folder.sessions);
                    let unsaved = sessions.filter(|s| s.is_unsaved()).map(Merged::key);
                    self.folder_row(line, folder, unsaved.collect(), cx)
                }
                None => line.into_any_element(),
            },
            Row::More(at) => match self.folders.get(at) {
                Some(folder) => self.more_row(line, folder, cx),
                None => line.into_any_element(),
            },
            Row::Session(at) => match self.found.get(at) {
                Some(session) => self.session_row(line, session, cx),
                None => line.into_any_element(),
            },
            Row::Vault(at) => match self.found.get(at) {
                Some(session) => self.vault_row(line, session, cx),
                None => line.into_any_element(),
            },
            Row::Machine(at, host) => match (self.found.get(at), self.hosts.get(host)) {
                (Some(session), Some(_)) => self.machine_row(line, session, host, cx),
                _ => line.into_any_element(),
            },
            Row::Delete(at, host) => match (self.found.get(at), self.hosts.get(host)) {
                (Some(session), Some(host)) => self.delete_row(line, session, host, cx),
                _ => line.into_any_element(),
            },
        }
    }

    /// Further in than its folder, if it has one.
    fn left(&self, by: f32) -> Pixels {
        px(if self.by_folder { by + INDENT } else { by })
    }

    /// Picks `sessions` to save. Takes the same room when there are none.
    fn check(
        &self,
        id: String,
        label: String,
        sessions: Vec<Key>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if sessions.is_empty() {
            return div().flex_none().size_4().into_any_element();
        }
        let picked = sessions.iter().filter(|key| self.picked.contains(key));
        let picked = picked.count();
        Checkbox::new(SharedString::from(id))
            .flex_none()
            .accessibility_label(label)
            .checked(picked == sessions.len())
            .indeterminate(picked > 0 && picked < sessions.len())
            .disabled(self.working.is_some())
            .on_change(cx.listener(move |this, _, _, cx| {
                // Not a click on the folder too.
                cx.stop_propagation();
                this.pick(sessions.clone(), cx);
            }))
            .into_any_element()
    }

    /// The line above the sessions, to save those that are picked.
    fn save_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, success) = (theme.muted_foreground, theme.success);
        let unsaved = self.found.iter().filter(|session| session.is_unsaved());
        let unsaved: Vec<_> = unsaved.map(Merged::key).collect();
        let count = unsaved.len();
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .h(px(ROW))
            .pl_3()
            .pr_5()
            .text_sm()
            .border_b_1()
            .border_color(theme.border);
        if let Some(saving) = &self.saving {
            let text = format!("Saving {} of {}", saving.at, saving.of);
            return bar
                .child(
                    div()
                        .id("saving")
                        .test_support()
                        .flex_1()
                        .text_color(muted)
                        .child(text),
                )
                .child(
                    Button::new("stop-saving")
                        .label(if saving.stopping { "Stopping" } else { "Stop" })
                        .disabled(saving.stopping)
                        .tooltip("Finishes the current session, and leaves the rest")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(saving) = &mut this.saving {
                                saving.stopping = true;
                            }
                            cx.notify();
                        })),
                );
        }
        let chosen = self.chosen.len();
        let total = self.chosen.iter().map(|session| session.latest.size).sum();
        let label = match chosen {
            0 => "Save to vault".to_string(),
            _ => format!("Save {chosen} to vault · {}", size(total)),
        };
        let all = if count == 0 {
            div().text_color(success).child("Nothing here to save")
        } else {
            div().child(format!("Select all {count} unsaved"))
        };
        bar.child(self.check("pick-all".into(), "Select all unsaved".into(), unsaved, cx))
            .child(all.flex_1())
            .child(
                Button::new("save-picked")
                    .primary()
                    .label(label)
                    .disabled(chosen == 0 || self.working.is_some())
                    .tooltip("Copies only what the vault doesn't have yet")
                    .on_click(cx.listener(|this, _, _, cx| this.save_picked(cx))),
            )
    }

    fn folder_row(
        &self,
        line: Div,
        folder: &Folder,
        unsaved: Vec<Key>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = folder.name();
        let check = self.check(
            format!("pick-folder-{name}"),
            format!("Select the unsaved sessions in {name}"),
            unsaved,
            cx,
        );
        let theme = cx.theme();
        let (muted, accent, ring) = (theme.muted_foreground, theme.sidebar_accent, theme.ring);
        let count = match folder.sessions {
            1 => "1 session".to_string(),
            count => format!("{count} sessions"),
        };
        let when = ago(now().saturating_sub(folder.modified));
        let about = format!("{count} · {when}");
        let state = if folder.open { "open" } else { "closed" };
        let project = folder.project.clone();
        line.id(SharedString::from(format!("folder-{name}")))
            .role(Role::Button)
            .aria_label(format!("{name}, {state}: {count}, {when}"))
            .test_support()
            .tab_index(0)
            .focus_visible(|row| row.border_color(ring))
            .cursor_pointer()
            .bg(theme.sidebar)
            .hover(|row| row.bg(accent))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.closed.remove(&project) {
                    this.closed.insert(project.clone());
                }
                this.arrange(cx);
            }))
            .child(check)
            .child(
                Icon::new(if folder.open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size_4()
                .text_color(muted),
            )
            .child(
                Icon::new(if folder.open {
                    IconName::FolderOpen
                } else {
                    IconName::Folder
                })
                .size_4()
                .text_color(theme.warning),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name),
            )
            .child(div().flex_none().text_xs().text_color(muted).child(about))
            .into_any_element()
    }

    fn more_row(&self, line: Div, folder: &Folder, cx: &mut Context<Self>) -> AnyElement {
        let label = if folder.all {
            format!("Show only the latest {LATEST}")
        } else {
            format!("Show all {}", folder.sessions)
        };
        let project = folder.project.clone();
        // In line with the titles above it.
        line.pl(self.left(32. + CHECK))
            .child(
                Button::new(SharedString::from(format!("more-{}", folder.name())))
                    .label(label)
                    .small()
                    .ghost()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.full.remove(&project) {
                            this.full.insert(project.clone());
                        }
                        this.arrange(cx);
                    })),
            )
            .into_any_element()
    }

    fn session_row(&self, line: Div, session: &Merged, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let name = display_title(&session.latest);
        let when = ago(now().saturating_sub(session.latest.modified));
        let project = project_name(session.project.as_ref());
        let (places, saved, color) = whereabouts(session, cx);
        let size = size(session.latest.size);
        let tool = tool_name(session.tool);
        let about = format!("{places}{saved}. {tool}, {project}, {size}, {when}");
        // Its folder says which project it is.
        let mut details = if self.by_folder {
            format!("· {size} · {when}")
        } else {
            format!("· {project} · {size} · {when}")
        };
        if let Some(why) = session.hidden() {
            details = format!("· {why} {details}");
        }
        line.pl_3()
            .id(SharedString::from(format!("session-{}", session.id)))
            .aria_label(format!("{name}: {about}"))
            .test_support()
            .when(self.picked.contains(&session.key()), |row| {
                row.bg(cx.theme().sidebar_accent)
            })
            .child(self.check(
                format!("pick-{}", session.id),
                format!("Select {name}"),
                {
                    let unsaved = session.is_unsaved().then(|| session.key());
                    unsaved.into_iter().collect()
                },
                cx,
            ))
            // The checkboxes stay in one column, and only the rest is indented.
            .child(
                div()
                    .flex_none()
                    .pl(self.left(0.))
                    .child(tool_icon(session.tool)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .id(SharedString::from(format!("title-{}", session.id)))
                            .truncate()
                            .tooltip({
                                let text = format!("{name}\n{about}");
                                move |window, cx| Tooltip::new(text.clone()).build(window, cx)
                            })
                            .child(name),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .text_xs()
                            .text_color(muted)
                            .whitespace_nowrap()
                            // Even an empty one would push the rest along.
                            .when(!places.is_empty(), |line| line.child(places))
                            .child(div().text_color(color).child(saved))
                            .child(div().min_w_0().truncate().child(details)),
                    ),
            )
            .child(self.session_buttons(session, cx))
            .into_any_element()
    }

    /// What is being done, and how far it is once that is known.
    fn progress(&self, doing: &str, cx: &Context<Self>) -> impl IntoElement {
        let (done, total) = self.copied.get();
        let known = total > 0;
        let amount = format!("{} of {}", size(done), size(total));
        let label = if known {
            format!("{doing} {amount}")
        } else {
            doing.to_string()
        };
        div()
            .id("copying")
            .aria_label(label)
            .test_support()
            .flex_none()
            .w(px(300.))
            .flex()
            .flex_col()
            .gap_2()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            // One line, as the row has no room for more.
            .child(
                div()
                    .flex()
                    .gap_3()
                    .whitespace_nowrap()
                    .child(div().flex_1().min_w_0().truncate().child(doing.to_string()))
                    .when(known, |line| line.child(div().flex_none().child(amount))),
            )
            .when(known, |column| {
                column.child(Progress::new("copied").value(percent(done, total)))
            })
    }

    fn session_buttons(&self, session: &Merged, cx: &mut Context<Self>) -> AnyElement {
        let id = &session.id;
        if let Some((_, doing)) = self.working.as_ref().filter(|(working, _)| working == id) {
            return self.progress(doing, cx).into_any_element();
        }
        let busy = self.working.is_some();
        let newest = session.newest();
        let here = Connection::ThisMachine;
        let bring = newest != Newest::Conflict
            && self.host(&here).is_some()
            && !session.is_current_on(&here);
        let shown = self.open.as_ref() == Some(id);
        let (open, deleting) = (shown && !self.deleting, shown && self.deleting);
        let nowhere = session.copies.is_empty();
        let trash = {
            let id = id.clone();
            Button::new(SharedString::from(format!("ask-delete-{id}")))
                .icon(trash_icon())
                .ghost()
                .tooltip(if nowhere {
                    "Not on any machine. Carryon can't delete from the vault yet"
                } else {
                    "Delete"
                })
                .accessibility_label("Delete")
                .disabled(busy || nowhere)
                .selected(deleting)
                .on_click(cx.listener(move |this, _, _, cx| this.toggle(&id, true, cx)))
        };
        if session.project.is_none() {
            return div().flex_none().child(trash).into_any_element();
        }
        let button =
            |name: &str| Button::new(SharedString::from(format!("{name}-{id}"))).disabled(busy);
        let command = session
            .copy_on(&here)
            .filter(|_| session.is_current_on(&here))
            .and_then(|copy| continue_command(copy, cfg!(windows)));
        let blocked = session.copy_on(&here).is_some_and(cannot_be_replaced);
        let bring = bring.then(|| {
            let session = session.clone();
            button("continue-here")
                .icon(bring_icon())
                .ghost()
                .disabled(busy || blocked)
                .tooltip(if blocked {
                    "Codex has an older copy here. Delete that one first"
                } else {
                    "Continue here: saves it if needed, and brings it to this machine"
                })
                .accessibility_label("Continue here")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send(&session, Some(&Connection::ThisMachine), cx);
                }))
        });
        let send = {
            let id = id.clone();
            let send = button("open")
                .selected(open)
                .on_click(cx.listener(move |this, _, _, cx| this.toggle(&id, false, cx)));
            if newest == Newest::Conflict {
                // It needs the user, so it says so.
                send.label("Settle")
            } else {
                send.icon(send_icon())
                    .ghost()
                    .tooltip("Send to another machine")
                    .accessibility_label("Send to another machine")
            }
        };
        let copy = command.map(|command| self.command_button(format!("resume-{id}"), command, cx));
        // A session is either here to continue, or can be brought here, so those
        // two share a place. The rest line up from row to row.
        let place = |button: Option<Button>| div().flex_none().size_8().children(button);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .child(place(bring.or(copy)))
            .child(send)
            .child(place(Some(trash)))
            .into_any_element()
    }

    /// A machine that has the session, and what deleting it there would lose.
    fn delete_row(
        &self,
        line: Div,
        session: &Merged,
        host: &Host,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (muted, warning) = (theme.muted_foreground, theme.warning);
        let connection = &host.connection;
        let id = format!("{}-{}", host.name(), session.id);
        let codex = session.tool == Tool::Codex;
        let state = session.copy_on(connection).map(|copy| copy.state);
        let (text, color) = match state {
            _ if codex => ("Codex deletes its own. Run this command there", muted),
            Some(SessionState::UpToDate | SessionState::UpdateAvailable) => {
                ("The vault has all of it, so you can get it back", muted)
            }
            Some(SessionState::ChangesToPush | SessionState::Diverged) => (
                "Its new work isn't in the vault, and can't be undeleted",
                warning,
            ),
            _ => ("It isn't in the vault, so it can't be undeleted", warning),
        };
        line.id(SharedString::from(format!("delete-row-{id}")))
            .aria_label(format!("{}: {text}", host.name()))
            .test_support()
            .pl(self.left(40. + CHECK))
            .bg(cx.theme().sidebar)
            .child(
                div()
                    .w(px(130.))
                    .flex_none()
                    .truncate()
                    .child(capitalized(place_name(connection))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(color)
                    .child(text),
            )
            .map(|row| {
                if codex {
                    return row.child(copy_codex_delete(&session.id, host.name()));
                }
                let (session, on) = (session.clone(), connection.clone());
                row.child(
                    Button::new(SharedString::from(format!("delete-{id}")))
                        .danger()
                        .label("Delete here")
                        .disabled(self.working.is_some())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.delete(&session, &on, cx);
                        })),
                )
            })
            .into_any_element()
    }

    fn vault_row(&self, line: Div, session: &Merged, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, warning, success) = (theme.muted_foreground, theme.warning, theme.success);
        let newest = session.newest();
        let vaults = session.vaults_copy().filter(|_| newest == Newest::Conflict);
        let about = vaults.map(|(said, size)| about_copy(said, size, session));
        let (text, color) = match newest {
            Newest::Conflict => match &about {
                Some((text, true)) => (text.as_str(), success),
                Some((text, false)) => (text.as_str(), muted),
                None => ("Has one of the copies", muted),
            },
            Newest::Vault => ("Has the latest", success),
            Newest::On(_) if session.in_vault => ("Has an older copy", warning),
            Newest::On(_) => ("Not saved yet", warning),
        };
        let unsaved = matches!(newest, Newest::On(_));
        line.id(SharedString::from(format!("vault-{}", session.id)))
            .aria_label(format!("Vault: {text}"))
            .test_support()
            .pl(self.left(40. + CHECK))
            .bg(cx.theme().sidebar)
            .child(div().w(px(130.)).flex_none().child("Vault"))
            .child(
                div()
                    .flex_1()
                    .text_xs()
                    .text_color(color)
                    .child(text.to_string()),
            )
            .when(unsaved, |row| {
                let id = SharedString::from(format!("save-{}", session.id));
                let session = session.clone();
                row.child(
                    Button::new(id)
                        .label("Save")
                        .tooltip("Saves it to the vault, and sends it nowhere else")
                        .disabled(self.working.is_some())
                        .on_click(cx.listener(move |this, _, _, cx| this.send(&session, None, cx))),
                )
            })
            .into_any_element()
    }

    /// What to say about a session on a machine, in which color, and whether it
    /// can be sent there.
    fn machine_note(&self, session: &Merged, at: usize, cx: &App) -> (String, Hsla, bool) {
        let listing = &self.listings[at];
        let connection = &self.hosts[at].connection;
        let theme = cx.theme();
        let (muted, warning, danger) = (theme.muted_foreground, theme.warning, theme.danger);
        let copy = session.copy_on(connection);
        let current = session.is_current_on(connection);
        let conflict = session.newest() == Newest::Conflict;
        let looked = self.looked(connection, session);
        let other_branch = self.other_branch(connection, session);
        let mut ready = false;
        let (text, color) = if copy.is_some_and(cannot_be_replaced) {
            let text = "Has an older copy. Delete it there to bring this one";
            (text.into(), muted)
        } else if conflict {
            match copy.map(|copy| copy.state) {
                Some(SessionState::Diverged) if copy.is_some_and(is_settled) => {
                    ("Has an older copy".into(), muted)
                }
                Some(SessionState::Diverged)
                    if let Some(copy) = copy
                        && let Some(apart) = &copy.apart =>
                {
                    let (text, newest) = about_copy(apart.said, copy.size, session);
                    (text, if newest { theme.success } else { danger })
                }
                Some(SessionState::Diverged) => (
                    "Continued here and somewhere else. Choose what to keep".into(),
                    danger,
                ),
                Some(SessionState::ChangesToPush) => (
                    "New work here too. Save one of them, then settle the other".into(),
                    danger,
                ),
                Some(SessionState::UpToDate) => ("Same as the vault".into(), muted),
                Some(_) => ("Has an older copy".into(), muted),
                None => ("Not here".into(), muted),
            }
        } else if current {
            ("Has the latest".into(), theme.success)
        } else {
            match looked {
                _ if listing.sessions.is_none() && listing.problem.is_some() => {
                    (listing.problem.clone().unwrap_or_default(), warning)
                }
                None | Some(Looked::Looking) => ("Checking".into(), muted),
                Some(Looked::Failed(problem)) => (problem.clone(), warning),
                // Trying is safe: without the folder, it only gets saved.
                Some(Looked::Unknown) => {
                    ready = true;
                    let text = "Update its helper to see whether it has the project's folder";
                    (text.into(), warning)
                }
                Some(Looked::At(place)) if !place.exists => (
                    format!(
                        "{} doesn't exist there. Clone or create it first",
                        place.path
                    ),
                    warning,
                ),
                _ => {
                    ready = true;
                    match (&other_branch, copy) {
                        (Some(branches), _) => (branch_warning(branches), warning),
                        (None, Some(_)) => ("Has an older copy".into(), muted),
                        (None, None) => ("Ready".into(), muted),
                    }
                }
            }
        };
        (text, color, ready)
    }

    /// What settles a conflict with the copy on a machine, and what to ask
    /// first once the user picked an older copy.
    fn settle_buttons(
        &self,
        session: &Merged,
        at: usize,
        cx: &mut Context<Self>,
    ) -> (Vec<Button>, Option<&'static str>) {
        let host = &self.hosts[at];
        let on = &host.connection;
        let id = format!("{}-{}", host.name(), session.id);
        let copy = session.copy_on(on).filter(|copy| !is_settled(copy));
        let conflict = session.newest() == Newest::Conflict;
        let Some(copy) = copy.filter(|_| conflict) else {
            return (Vec::new(), None);
        };
        let busy = self.working.is_some();
        let last = session.last_said();
        let button = |name: &str| Button::new(SharedString::from(format!("{name}-{id}"))).small();
        let unsure = self.unsure.as_ref();
        if let Some((_, _, action)) = unsure.filter(|(id, c, _)| *id == session.id && c == on)
            && let Some([question, label]) = action.warning(copy, last)
        {
            let (session, on, action) = (session.clone(), on.clone(), *action);
            let sure = button("sure")
                .danger()
                .label(label)
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settle(&session, &on, action, cx);
                }));
            let cancel =
                button("cancel")
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.unsure = None;
                        cx.notify();
                    }));
            return (vec![cancel, sure], Some(question));
        }
        let buttons = ways_to_settle(copy).iter().map(|action| {
            let (session, on, action) = (session.clone(), on.clone(), *action);
            let ask = action.warning(copy, last).is_some();
            button(action.id)
                .label(action.label)
                .tooltip(action.explanation)
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if ask {
                        this.unsure = Some((session.id.clone(), on.clone(), action));
                        cx.notify();
                    } else {
                        this.settle(&session, &on, action, cx);
                    }
                }))
        });
        (buttons.collect(), None)
    }

    /// One machine, and what can be done with the session there.
    fn machine_row(
        &self,
        line: Div,
        session: &Merged,
        at: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let host = &self.hosts[at];
        let connection = &host.connection;
        let id = format!("{}-{}", host.name(), session.id);
        let copy = session.copy_on(connection);
        let current = session.is_current_on(connection);
        let conflict = session.newest() == Newest::Conflict;
        let (text, color, ready) = self.machine_note(session, at, cx);
        let busy = self.working.is_some();
        let (settle, question) = self.settle_buttons(session, at, cx);
        let (text, color) = match question {
            Some(question) => (question.into(), cx.theme().warning),
            None => (text, color),
        };
        let windows = cfg!(windows) && *connection == Connection::ThisMachine;
        let resume = copy
            .filter(|_| current)
            .and_then(|copy| continue_command(copy, windows))
            .map(|command| self.command_button(format!("resume-{id}"), command, cx));
        let label = if *connection == Connection::ThisMachine {
            "Continue here"
        } else {
            "Send"
        };
        line.id(SharedString::from(format!("machine-{id}")))
            .aria_label(format!("{}: {text}", host.name()))
            .test_support()
            .pl(self.left(40. + CHECK))
            .bg(cx.theme().sidebar)
            .child(
                div()
                    .w(px(130.))
                    .flex_none()
                    .truncate()
                    .child(capitalized(place_name(connection))),
            )
            .child(
                div()
                    .id(SharedString::from(format!("machine-note-{id}")))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(color)
                    .tooltip({
                        let text = text.clone();
                        move |window, cx| Tooltip::new(text.clone()).build(window, cx)
                    })
                    .child(text),
            )
            .children(settle)
            .when(!conflict && !current, |row| {
                let (session, to) = (session.clone(), connection.clone());
                row.child(
                    Button::new(SharedString::from(format!("send-{id}")))
                        .label(label)
                        .disabled(busy || !ready)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send(&session, Some(&to), cx);
                        })),
                )
            })
            .children(resume)
            .into_any_element()
    }

    fn list(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.rows.is_empty() {
            let reading = self.listings.iter().any(|listing| listing.running);
            let text = if reading {
                "Reading the sessions"
            } else {
                "No sessions to show."
            };
            return note_text(text, cx).into_any_element();
        }
        div()
            .flex_1()
            .min_h_0()
            .relative()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .flex()
            .flex_col()
            .child(self.save_bar(cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        uniform_list(
                            "sessions",
                            self.rows.len(),
                            cx.processor(|this, range: Range<usize>, _, cx| {
                                let rows = this.rows.get(range).unwrap_or_default();
                                rows.iter()
                                    .map(|row| this.row(*row, cx))
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(&self.scroll)
                        .size_full(),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
            .into_any_element()
    }
}

impl Folder {
    fn name(&self) -> String {
        match &self.project {
            None => "Outside the code folder".into(),
            project => project_name(project.as_ref()),
        }
    }

    /// Whether there are enough to not show all at first. Hiding just one
    /// would save no room.
    fn has_more(&self) -> bool {
        self.sessions > LATEST + 1
    }
}

/// Sorts sessions, which have the latest first, into their folders.
fn into_folders(sessions: &mut [Merged]) -> Vec<Folder> {
    let mut folders: Vec<Folder> = Vec::new();
    let mut places = HashMap::new();
    for session in &*sessions {
        let at = *places.entry(session.project.clone()).or_insert_with(|| {
            folders.push(Folder {
                project: session.project.clone(),
                sessions: 0,
                modified: session.latest.modified,
                open: true,
                all: false,
            });
            folders.len() - 1
        });
        folders[at].sessions += 1;
    }
    // Those can't go anywhere.
    folders.sort_by_key(|folder| folder.project.is_none());
    let order = folders.iter().enumerate();
    let places: HashMap<_, _> = order.map(|(at, f)| (f.project.clone(), at)).collect();
    // Keeps the latest first within each.
    sessions.sort_by_key(|session| places[&session.project]);
    folders
}

fn project_name(project: Option<&ProjectKey>) -> String {
    match project {
        // One in the code folder itself.
        Some(project) if project.path().is_empty() => project.to_string(),
        Some(project) => project.path().to_string(),
        None => "outside the code folder".into(),
    }
}

/// Why something failed. A helper from before Codex looks for its sessions
/// among Claude's, and says there is no such one.
fn explain(error: &SyncError, tool: Tool) -> String {
    let text = error.to_string();
    if tool == Tool::Codex && text.contains("neither here nor in the vault") {
        "its helper is too old for Codex sessions. Open it under Hosts to update it".into()
    } else {
        text
    }
}

/// Whether the latest can't be brought to where this copy is. Codex would mix
/// the two up.
fn cannot_be_replaced(copy: &Listed) -> bool {
    copy.tool == Tool::Codex && is_settled(copy)
}

/// One of the copies of a conflict: whether it is the newest, how old and how
/// large.
fn about_copy(said: Option<u64>, bytes: u64, session: &Merged) -> (String, bool) {
    let size = size(bytes);
    let Some(said) = said else {
        return (size, false);
    };
    let newest = Some(said) == session.last_said();
    let which = if newest { "Newest" } else { "Older" };
    let when = ago(now().saturating_sub(said));
    (format!("{which} · {when} · {size}"), newest)
}

/// Where it is, and whether the vault has it, in that color.
fn whereabouts(session: &Merged, cx: &App) -> (String, &'static str, Hsla) {
    let theme = cx.theme();
    let names = |current: bool| {
        let copies = session.copies.iter();
        let names = copies
            .filter(|(on, _)| session.is_current_on(on) == current)
            .map(|(on, _)| capitalized(place_name(on)));
        names.collect::<Vec<_>>().join(", ")
    };
    let newest = session.newest();
    let mut places = names(true);
    // What the others have is older, except in a conflict.
    let others = names(false);
    if newest == Newest::Conflict {
        places = others;
    } else if places.is_empty() && !others.is_empty() {
        places = format!("Older on {others}");
    }
    let separator = if places.is_empty() { "" } else { " ·" };
    let (saved, color) = match newest {
        Newest::Conflict => ("conflict", theme.danger),
        Newest::Vault if session.copies.is_empty() => ("Only in the vault", theme.success),
        Newest::Vault => ("in the vault", theme.success),
        Newest::On(_) if session.in_vault => ("new work not in the vault", theme.warning),
        Newest::On(_) => ("not in the vault", theme.warning),
    };
    (places + separator, saved, color)
}

/// What to say once the picked sessions are saved, and whether all were.
fn saved_outcome(saved: usize, of: usize, problems: &[String]) -> (String, bool) {
    let sessions = if of == 1 {
        "session is"
    } else {
        "sessions are"
    };
    let mut text = if saved == of {
        format!("{saved} {sessions} saved in the vault.")
    } else {
        format!("{saved} of {of} {sessions} saved in the vault.")
    };
    // The rest are still picked.
    if let Some(problem) = problems.first() {
        text = format!("{text} {problem}");
    }
    if problems.len() > 1 {
        text = format!("{text} {} more failed too.", problems.len() - 1);
    }
    (text, problems.is_empty())
}

#[allow(clippy::cast_precision_loss, reason = "it is for a small bar")]
fn percent(done: u64, total: u64) -> f32 {
    done as f32 / total.max(1) as f32 * 100.
}

/// A machine's name in a sentence, without the user.
fn place_name(connection: &Connection) -> &str {
    match connection {
        Connection::ThisMachine => "this machine",
        other => other.name().rsplit('@').next().unwrap_or_default(),
    }
}

/// Only "this machine" isn't a name.
fn capitalized(name: &str) -> String {
    name.replace("this machine", "This machine")
}

impl Render for Sessions {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let page = div().size_full().flex().flex_col().gap_3().p_6().child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(title("Sessions", "", muted))
                .children(self.hidden_button(cx)),
        );
        if self.vault.is_none() {
            return page.child(status_line(
                "sessions-need-vault",
                "Set up the vault first. It is where sessions are saved.".into(),
                muted,
            ));
        }
        let waiting = self.listings.iter().filter(|l| l.running).count();
        let label = match waiting {
            0 => "Refresh".to_string(),
            _ => format!("Reading {waiting}"),
        };
        page.child(
            div()
                .flex()
                .gap_2()
                .child(field("find-session", "Find a session", &self.search))
                .child(
                    Button::new("refresh")
                        .label(label)
                        .loading(waiting > 0)
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                ),
        )
        .child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap_3()
                .child(self.filters(cx))
                .child(self.layout_buttons(cx)),
        )
        .children(self.problems(cx))
        .when_some(self.outcome.clone(), |page, (text, worked)| {
            let color = if worked {
                cx.theme().success
            } else {
                cx.theme().danger
            };
            page.child(status_line("outcome", text, color))
        })
        .child(self.list(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_have_the_latest_first_and_those_outside_last() {
        let listed = |id: u32, project: Option<&str>, modified| Listed {
            tool: Tool::Claude,
            id: SessionId::new(&format!("0b5e3c0e-7a51-4a55-9d3b-{id:012}")).unwrap(),
            project: project.map(|path| ProjectKey::new("code", path).unwrap()),
            path: None,
            title: Some(id.to_string()),
            modified,
            size: 1,
            in_git: None,
            automated: false,
            archived: false,
            empty: false,
            branch: None,
            other_branch: None,
            apart: None,
            state: SessionState::OnlyHere,
        };
        let sessions = [
            listed(1, Some("a"), 10),
            listed(2, None, 50),
            listed(3, Some("b"), 40),
            listed(4, Some("a"), 30),
            listed(5, Some("b"), 20),
        ];
        let mut found = merge([(&Connection::ThisMachine, &sessions[..])]);
        let folders = into_folders(&mut found);
        let folders: Vec<_> = folders
            .iter()
            .map(|f| (f.name(), f.sessions, f.modified))
            .collect();
        assert_eq!(
            folders,
            [
                ("b".into(), 2, 40),
                ("a".into(), 2, 30),
                ("Outside the code folder".into(), 1, 50),
            ]
        );
        let titles = found.iter().map(|s| s.latest.title.as_deref().unwrap());
        assert_eq!(titles.collect::<Vec<_>>(), ["3", "5", "4", "1", "2"]);
    }
}
