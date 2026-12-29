//! The window: hosts down the side, and a page for the chosen host or the
//! vault.

use std::{path::PathBuf, sync::Arc};

use carryon_hosts::{
    Check, Config, Connection, DEFAULT_VAULT, HelperState, HelperStatus, Host, Outcome, Report,
    VaultPlace,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, PathPromptOptions, Render, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable as _, Theme, ThemeMode,
        button::{Button, ButtonVariants},
        input::{InputEvent, InputState},
        scroll::{ScrollableElement as _, ScrollbarMode},
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

use crate::{
    Request,
    backend::Backend,
    sessions::Sessions,
    ui::{field, note_text, status_line, title},
    update::{State, Updates},
};

/// From Lucide (ISC), as are GPUI Kit's, which leave this one out.
const UPDATE_ICON: &[u8] = include_bytes!("../assets/update.svg");

pub fn apply_theme(window: &mut Window, cx: &mut App) {
    Theme::change(ThemeMode::Dark, Some(window), cx);
    // Hidden until used, one wouldn't show that there is more to scroll to.
    Theme::set_scrollbar_mode(ScrollbarMode::Always, cx);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Page {
    Sessions,
    Host(Connection),
    Vault,
}

/// The latest check of something. A check that finishes after a newer one
/// started is ignored.
#[derive(Default)]
struct Checked {
    latest: usize,
    running: bool,
    report: Option<Report>,
}

impl Checked {
    fn start(&mut self) -> usize {
        self.latest += 1;
        self.running = true;
        self.latest
    }

    fn finish(&mut self, number: usize, report: Report) -> bool {
        let current = number == self.latest;
        if current {
            self.running = false;
            self.report = Some(report);
        }
        current
    }

    /// Forgets the result, and ignores a check still running.
    fn clear(&mut self) {
        self.latest += 1;
        self.running = false;
        self.report = None;
    }
}

/// What the user asked to do with a host's helper.
#[derive(Debug, Clone, Copy)]
enum HelperAction {
    Install(&'static str),
    Uninstall,
}

pub struct MainWindow {
    backend: Arc<dyn Backend>,
    config: Config,
    settings: PathBuf,
    /// The settings file couldn't be read, so it must not be replaced.
    read_only: bool,
    problem: Option<SharedString>,
    page: Page,
    /// Beside `config.hosts`, by connection.
    checks: Vec<(Connection, Checked)>,
    distros: Vec<String>,
    /// The host whose helper is being installed or removed.
    /// The hosts whose helpers are being changed.
    changing_helpers: Vec<Connection>,
    /// Whether that is because all were asked for.
    updating_all: bool,
    ssh_name: Entity<InputState>,
    code_folder: Entity<InputState>,
    vault_folder: Entity<InputState>,
    vault_host: Option<Connection>,
    vault_check: Checked,
    sessions: Entity<Sessions>,
}

impl MainWindow {
    pub fn new(
        settings: PathBuf,
        backend: Arc<dyn Backend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (config, problem) = match Config::load(&settings) {
            Ok(config) => (config, None),
            Err(e) => (Config::default(), Some(SharedString::from(e.to_string()))),
        };
        let vault = config.vault.clone();
        let vault_path = vault.as_ref().map_or(DEFAULT_VAULT, |vault| &vault.path);
        let ssh_name = cx.new(|cx| InputState::new(window, cx).placeholder("name or user@host"));
        let code_folder =
            cx.new(|cx| InputState::new(window, cx).placeholder("Choose your code folder"));
        let vault_folder = cx.new(|cx| InputState::new(window, cx).default_value(vault_path));

        cx.subscribe_in(
            &ssh_name,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.add_ssh(window, cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &code_folder,
            window,
            |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.check_host(cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &vault_folder,
            window,
            |this, _, event: &InputEvent, _, cx| {
                match event {
                    InputEvent::PressEnter { .. } => this.check_vault(cx),
                    // The result was for another folder.
                    InputEvent::Change => {
                        this.vault_check.clear();
                        cx.notify();
                    }
                    _ => {}
                }
            },
        )
        .detach();

        let finding = cx.background_executor().spawn({
            let backend = backend.clone();
            async move { backend.distros() }
        });
        cx.spawn(async move |this, cx| {
            let distros = finding.await;
            let _ = this.update(cx, |this, cx| {
                this.distros = distros;
                cx.notify();
            });
        })
        .detach();

        // Until there is a vault, setting up comes first.
        let first = match config.hosts.first() {
            _ if config.vault.is_some() => Page::Sessions,
            Some(host) => Page::Host(host.connection.clone()),
            None => Page::Vault,
        };
        cx.observe_global::<Updates>(|_, cx| cx.notify()).detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() && this.page == Page::Sessions {
                this.sessions.update(cx, Sessions::come_back);
            }
        })
        .detach();
        let sessions = cx.new(|cx| Sessions::new(backend.clone(), window, cx));
        let mut this = Self {
            backend,
            config,
            settings,
            read_only: problem.is_some(),
            problem,
            page: Page::Vault,
            checks: Vec::new(),
            distros: Vec::new(),
            changing_helpers: Vec::new(),
            updating_all: false,
            ssh_name,
            code_folder,
            vault_folder,
            vault_host: vault.map(|vault| vault.host),
            vault_check: Checked::default(),
            sessions,
        };
        this.show(first, window, cx);
        // Does nothing until there is one.
        this.check_vault(cx);
        // So one that needs attention shows it without being opened. The one
        // shown is being checked already.
        for host in this.config.hosts.clone() {
            if this.checked(&host.connection).is_none() {
                this.start_check(&host.connection, cx);
            }
        }
        this
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn page(&self) -> &Page {
        &self.page
    }

    /// Goes to `page`, checking a host the first time it is shown.
    fn show(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.page = page;
        self.open_sessions(cx);
        if let Some(host) = self.shown_host().cloned() {
            self.code_folder
                .update(cx, |input, cx| input.set_value(host.code, window, cx));
            let checked = self.checked(&host.connection);
            if checked.is_none_or(|checked| !checked.running && checked.report.is_none()) {
                self.start_check(&host.connection, cx);
            }
        }
        cx.notify();
    }

    /// Reads the sessions, if they are shown.
    fn open_sessions(&self, cx: &mut Context<Self>) {
        let config = &self.config;
        if self.page == Page::Sessions {
            self.sessions.update(cx, |page, cx| page.open(config, cx));
        }
    }

    fn shown_host(&self) -> Option<&Host> {
        let Page::Host(connection) = &self.page else {
            return None;
        };
        self.config
            .hosts
            .iter()
            .find(|host| host.connection == *connection)
    }

    fn checked(&self, connection: &Connection) -> Option<&Checked> {
        let (_, checked) = self.checks.iter().find(|(c, _)| c == connection)?;
        Some(checked)
    }

    fn checked_mut(&mut self, connection: &Connection) -> &mut Checked {
        let at = self.checks.iter().position(|(c, _)| c == connection);
        let at = at.unwrap_or_else(|| {
            self.checks.push((connection.clone(), Checked::default()));
            self.checks.len() - 1
        });
        &mut self.checks[at].1
    }

    fn save(&mut self) {
        if self.read_only {
            return;
        }
        self.problem = self
            .config
            .save(&self.settings)
            .err()
            .map(|e| e.to_string().into());
    }

    fn add(&mut self, connection: Connection, window: &mut Window, cx: &mut Context<Self>) {
        if self.config.add(connection.clone()) {
            self.save();
        }
        self.show(Page::Host(connection), window, cx);
    }

    fn add_ssh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.ssh_name.read(cx).value();
        // Nothing happens to a name that can't be one: the button is off.
        if let Some(connection) = Connection::ssh(&typed) {
            self.ssh_name
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.add(connection, window, cx);
        }
    }

    fn remove(&mut self, connection: &Connection, window: &mut Window, cx: &mut Context<Self>) {
        self.config
            .hosts
            .retain(|host| host.connection != *connection);
        self.checks.retain(|(c, _)| c != connection);
        if self.vault_host.as_ref() == Some(connection) {
            self.vault_host = None;
            self.vault_check.clear();
        }
        self.save();
        let next = self
            .config
            .hosts
            .first()
            .map_or(Page::Vault, |host| Page::Host(host.connection.clone()));
        self.show(next, window, cx);
    }

    /// Takes the code folder as typed, and checks the shown host again.
    fn check_host(&mut self, cx: &mut Context<Self>) {
        let typed = self.code_folder.read(cx).value().trim().to_string();
        let Page::Host(connection) = self.page.clone() else {
            return;
        };
        let host = self
            .config
            .hosts
            .iter_mut()
            .find(|host| host.connection == connection);
        if let Some(host) = host
            && host.code != typed
        {
            host.code = typed;
            self.save();
        }
        self.start_check(&connection, cx);
    }

    /// Lets the user pick this machine's code folder.
    fn browse(window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose your code folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let folder = match picked.await {
                Ok(Ok(Some(folders))) => folders.into_iter().next(),
                Ok(Err(e)) => {
                    let _ = this.update(cx, |this, cx| {
                        this.problem = Some(format!("Can't open the folder picker: {e:#}").into());
                        cx.notify();
                    });
                    None
                }
                // Cancelled.
                _ => None,
            };
            let Some(folder) = folder else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                // The user may have gone to another host meanwhile.
                this.show(Page::Host(Connection::ThisMachine), window, cx);
                let folder = folder.display().to_string();
                this.code_folder
                    .update(cx, |input, cx| input.set_value(folder, window, cx));
                this.check_host(cx);
            });
        })
        .detach();
    }

    fn change_helper(
        &mut self,
        connection: Connection,
        action: HelperAction,
        cx: &mut Context<Self>,
    ) {
        if self.changing_helpers.contains(&connection) {
            return;
        }
        // Each of several can add its own.
        if self.changing_helpers.is_empty() && !self.read_only {
            self.problem = None;
        }
        self.changing_helpers.push(connection.clone());
        let backend = self.backend.clone();
        let changing = cx.background_executor().spawn({
            let connection = connection.clone();
            async move {
                match action {
                    HelperAction::Install(target) => backend.install_helper(&connection, target),
                    HelperAction::Uninstall => backend.uninstall_helper(&connection),
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = changing.await;
            let _ = this.update(cx, |this, cx| {
                this.changing_helpers.retain(|c| *c != connection);
                match result {
                    Ok(()) => {
                        // Until the check below says so too.
                        let mut checks = this.checks.iter_mut();
                        if matches!(action, HelperAction::Install(_))
                            && let Some((_, checked)) = checks.find(|(c, _)| *c == connection)
                            && let Some(report) = &mut checked.report
                            && let Some(helper) = &mut report.helper
                        {
                            helper.state = HelperState::Ready;
                        }
                    }
                    Err(e) => {
                        let name = connection.name();
                        let new = format!("Couldn't change the helper on {name}: {e}");
                        this.problem = Some(match &this.problem {
                            Some(before) => format!("{before}. {new}").into(),
                            None => new.into(),
                        });
                    }
                }
                this.start_check(&connection, cx);
                if this.changing_helpers.is_empty() {
                    this.updating_all = false;
                    // The new ones may say more about their sessions.
                    if this.page == Page::Sessions {
                        let config = &this.config;
                        this.sessions.update(cx, |page, cx| page.open(config, cx));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Updates the helper on every host that has an older one.
    fn update_all(&mut self, cx: &mut Context<Self>) {
        self.updating_all = true;
        for (connection, target) in self.updates_for_helpers() {
            self.change_helper(connection, HelperAction::Install(target), cx);
        }
    }

    fn start_check(&mut self, connection: &Connection, cx: &mut Context<Self>) {
        let mut hosts = self.config.hosts.iter();
        // It may have been removed meanwhile.
        let Some(host) = hosts.find(|host| host.connection == *connection).cloned() else {
            return;
        };
        let connection = connection.clone();
        let number = self.checked_mut(&connection).start();
        let backend = self.backend.clone();
        let checking = cx
            .background_executor()
            .spawn(async move { backend.verify(&host) });
        cx.spawn(async move |this, cx| {
            let report = checking.await;
            let _ = this.update(cx, |this, cx| {
                // It may have been removed meanwhile.
                let mut checks = this.checks.iter_mut();
                if let Some((_, checked)) = checks.find(|(c, _)| *c == connection) {
                    checked.finish(number, report);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn choose_vault_host(&mut self, connection: Connection, cx: &mut Context<Self>) {
        self.vault_host = Some(connection);
        self.vault_check.clear();
        cx.notify();
    }

    /// Checks the vault folder, and uses it if it works.
    fn check_vault(&mut self, cx: &mut Context<Self>) {
        let path = self.vault_folder.read(cx).value().trim().to_string();
        let hosts = &self.config.hosts;
        let host = hosts
            .iter()
            .find(|host| Some(&host.connection) == self.vault_host.as_ref())
            .cloned();
        let Some(host) = host.filter(|_| !path.is_empty()) else {
            return;
        };
        let number = self.vault_check.start();
        let backend = self.backend.clone();
        let place = VaultPlace {
            host: host.connection.clone(),
            path: path.clone(),
        };
        let checking = cx
            .background_executor()
            .spawn(async move { backend.verify_vault(&host, &path) });
        cx.spawn(async move |this, cx| {
            let report = checking.await;
            let works = report.outcome() != Outcome::Bad;
            let _ = this.update(cx, |this, cx| {
                if this.vault_check.finish(number, report) && works {
                    this.config.vault = Some(place);
                    this.save();
                    // It may have been waiting for this.
                    this.open_sessions(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Offers a vault that was found on a host, until one is chosen. Another
    /// machine's Carryon started it, and the settings here don't know.
    fn vault_offer(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.config.vault.is_some() {
            return None;
        }
        let host = self.config.hosts.iter().find(|host| {
            self.checked(&host.connection)
                .and_then(|checked| checked.report.as_ref())
                .is_some_and(|report| report.has_vault)
        })?;
        let connection = host.connection.clone();
        let text = format!(
            "{} already has a vault, in {DEFAULT_VAULT}. Use it to get the sessions saved there.",
            host.name()
        );
        Some(
            div()
                .m_3()
                .mb_0()
                .p_3()
                .flex()
                .items_center()
                .gap_3()
                .rounded_lg()
                .border_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().sidebar)
                .child(div().flex_1().min_w_0().child(status_line(
                    "vault-found",
                    text,
                    cx.theme().foreground,
                )))
                .child(
                    Button::new("use-found-vault")
                        .primary()
                        .label("Use this vault")
                        .loading(self.vault_check.running)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.vault_host = Some(connection.clone());
                            this.vault_folder.update(cx, |input, cx| {
                                input.set_value(DEFAULT_VAULT, window, cx);
                            });
                            // After the field has said it changed, which
                            // forgets any check.
                            cx.defer_in(window, |this, _, cx| this.check_vault(cx));
                        })),
                ),
        )
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let hosts: Vec<_> = self
            .config
            .hosts
            .iter()
            .map(|host| {
                let connection = &host.connection;
                let dot = self.checked(connection).map_or(muted, |c| dot(c, cx));
                let name = connection.name().to_string();
                let page = Page::Host(connection.clone());
                self.sidebar_row(name.into(), connection.kind().into(), dot, page, cx)
            })
            .collect();
        let (vault, dot) = match &self.config.vault {
            Some(vault) => (vault.host.name().to_string(), dot(&self.vault_check, cx)),
            None => ("Not set up".into(), cx.theme().warning),
        };
        let places = div()
            .id("sidebar")
            .size_full()
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .child(self.sidebar_row(
                "Sessions".into(),
                "".into(),
                cx.theme().sidebar_primary,
                Page::Sessions,
                cx,
            ))
            .child(self.hosts_heading(cx))
            .children(hosts)
            .child(self.add_section(cx))
            .child(heading("Saved to", muted))
            .child(self.sidebar_row("Vault".into(), vault.into(), dot, Page::Vault, cx))
            .overflow_y_scrollbar();
        div()
            .w(px(270.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().border)
            .child(div().flex_1().min_h_0().child(places))
            // Stays in view however many hosts there are.
            .child(
                div()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .id("version")
                            .test_support()
                            .text_center()
                            .text_xs()
                            .text_color(muted)
                            .child(concat!("Carryon ", env!("CARGO_PKG_VERSION"))),
                    )
                    .children(self.updates(cx)),
            )
    }

    /// How this copy stands with releases. Looks for a newer one, or restarts
    /// into it once it is downloaded.
    fn updates(&self, cx: &App) -> Option<impl IntoElement> {
        let Updates { state, requests } = cx.try_global::<Updates>()?;
        let note = match state {
            State::Unsupported => Some("This copy can't update itself"),
            State::UpToDate => Some("Up to date"),
            State::Failed => Some("Couldn't check for updates"),
            State::Checking | State::Downloading(_) | State::Ready(_) => None,
        };
        let requests = requests.clone();
        let ask = move |request| {
            // Fails only once the app is quitting.
            let _ = requests.unbounded_send(request);
        };
        let button = match state {
            State::Unsupported => None,
            State::Ready(version) => Some(
                Button::new("restart-to-update")
                    .primary()
                    .label(format!("Restart to update to {version}"))
                    // Interrupting a copy loses nothing, but it would start over.
                    .disabled(self.sessions.read(cx).is_working())
                    .on_click(move |_, _, _| ask(Request::Update)),
            ),
            State::Checking | State::Downloading(_) | State::UpToDate | State::Failed => {
                let (label, busy) = match state {
                    State::Checking => ("Checking for updates".into(), true),
                    State::Downloading(version) => (format!("Downloading {version}"), true),
                    _ => ("Check for updates".into(), false),
                };
                Some(
                    Button::new("check-for-updates")
                        .small()
                        .ghost()
                        .label(label)
                        .disabled(busy)
                        .on_click(move |_, _, _| ask(Request::CheckForUpdates)),
                )
            }
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .children(note.map(|note| {
                    div()
                        .id("update-note")
                        .test_support()
                        .text_center()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(note)
                }))
                .children(button),
        )
    }

    /// Which build to update a host's helper to, when the one there is older.
    fn update_for(&self, connection: &Connection) -> Option<&'static str> {
        let helper = self.checked(connection)?.report.as_ref()?.helper?;
        let older = matches!(helper.state, HelperState::Outdated | HelperState::TooOld);
        helper.target.filter(|_| older)
    }

    /// The hosts with an older helper, and the build each needs.
    fn updates_for_helpers(&self) -> Vec<(Connection, &'static str)> {
        let hosts = self.config.hosts.iter();
        hosts
            .filter_map(|host| {
                let target = self.update_for(&host.connection)?;
                Some((host.connection.clone(), target))
            })
            .collect()
    }

    /// The line above the hosts. For one update, there is the host's own.
    fn hosts_heading(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let updates = self.updates_for_helpers();
        let names: Vec<_> = updates.iter().map(|(on, _)| on.name()).collect();
        let label = if self.updating_all {
            "Updating"
        } else {
            "Update all"
        };
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(heading("Hosts", cx.theme().muted_foreground))
            .when(self.updating_all || updates.len() > 1, |row| {
                row.child(
                    Button::new("update-all")
                        .icon(
                            Icon::default()
                                .data(UPDATE_ICON)
                                .text_color(cx.theme().warning),
                        )
                        .label(label)
                        .xsmall()
                        .ghost()
                        .disabled(!self.changing_helpers.is_empty())
                        .tooltip(format!("Updates the helper on {}", names.join(", ")))
                        .on_click(cx.listener(|this, _, _, cx| this.update_all(cx))),
                )
            })
    }

    fn sidebar_row(
        &self,
        name: SharedString,
        note: SharedString,
        dot: Hsla,
        page: Page,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = match &page {
            Page::Host(connection) => format!("host-{}-{}", connection.kind(), name),
            Page::Vault => "vault".into(),
            Page::Sessions => "sessions-page".into(),
        };
        let update_id = SharedString::from(format!("update-{name}"));
        let selected = self.page == page;
        let update = match &page {
            Page::Host(connection) => self
                .update_for(connection)
                .map(|target| (connection.clone(), target)),
            _ => None,
        };
        let (accent, ring) = (cx.theme().sidebar_accent, cx.theme().ring);
        div()
            .id(SharedString::from(id))
            .role(Role::Button)
            .aria_label(name.clone())
            .test_support()
            .tab_index(0)
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .focus_visible(|row| row.border_color(ring))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1p5()
            .rounded_md()
            .cursor_pointer()
            .when(selected, |row| row.bg(accent))
            .hover(|row| row.bg(accent))
            .on_click(cx.listener(move |this, _, window, cx| this.show(page.clone(), window, cx)))
            .child(div().size_2().flex_none().rounded_full().bg(dot))
            .child(div().flex_1().min_w_0().truncate().child(name))
            .when_some(update, |row, (connection, target)| {
                let changing = self.changing_helpers.contains(&connection);
                row.child(
                    Button::new(update_id)
                        .icon(
                            Icon::default()
                                .data(UPDATE_ICON)
                                .text_color(cx.theme().warning),
                        )
                        .small()
                        .ghost()
                        .loading(changing)
                        .disabled(changing)
                        .tooltip("Update its helper")
                        .accessibility_label(format!("Update the helper on {}", connection.name()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            // Not a click on the host too.
                            cx.stop_propagation();
                            let action = HelperAction::Install(target);
                            this.change_helper(connection.clone(), action, cx);
                        })),
                )
            })
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(note),
            )
            .into_any_element()
    }

    /// The distros not added yet, and a field for an SSH name.
    fn add_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let distros = self
            .distros
            .iter()
            .map(|distro| Connection::Wsl {
                distro: distro.clone(),
            })
            .filter(|new| !self.config.hosts.iter().any(|h| h.connection == *new))
            .map(|new| {
                Button::new(SharedString::from(format!("add-{}", new.name())))
                    .label(format!("Add {} (WSL)", new.name()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.add(new.clone(), window, cx);
                    }))
            })
            .collect::<Vec<_>>();
        let typed = self.ssh_name.read(cx).value();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_3()
            .child(heading("Add a host", cx.theme().muted_foreground))
            .children(distros)
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(field("ssh-name", "SSH name", &self.ssh_name))
                    .child(
                        Button::new("add-ssh")
                            .label("Add SSH")
                            .disabled(Connection::ssh(&typed).is_none())
                            .on_click(cx.listener(|this, _, window, cx| this.add_ssh(window, cx))),
                    ),
            )
    }

    fn host_page(&self, host: &Host, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let connection = host.connection.clone();
        let checked = self.checked(&connection);
        let running = checked.is_some_and(|checked| checked.running);
        let helper = checked
            .and_then(|checked| checked.report.as_ref())
            .and_then(|report| report.helper);
        let removable = connection != Connection::ThisMachine;
        page()
            .child(title(host.name(), connection.kind(), muted))
            .child(
                div().text_sm().text_color(muted).child(
                    "Code folder: the same projects should be in this folder on every host.",
                ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(field("code-folder", "Code folder", &self.code_folder))
                    // The picker only shows this machine's folders.
                    .when(connection == Connection::ThisMachine, |row| {
                        row.child(
                            Button::new("browse")
                                .label("Browse")
                                .on_click(cx.listener(|_, _, window, cx| Self::browse(window, cx))),
                        )
                    })
                    .child(
                        Button::new("check-host")
                            .primary()
                            .label(if running { "Checking" } else { "Check" })
                            .loading(running)
                            .on_click(cx.listener(|this, _, _, cx| this.check_host(cx))),
                    ),
            )
            .child(results(checked, cx))
            .when_some(helper, |page, helper| {
                page.children(self.install_offer(&connection, helper, cx))
            })
            .when(removable, |page| {
                page.child(self.removal(connection, helper, cx))
            })
            .overflow_y_scrollbar()
            .into_any_element()
    }

    /// Installs or updates the helper, saying what that does before it is
    /// clicked.
    fn install_offer(
        &self,
        connection: &Connection,
        helper: HelperStatus,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let label = match helper.state {
            HelperState::Missing => "Install helper",
            HelperState::Outdated | HelperState::TooOld => "Update helper",
            HelperState::Ready | HelperState::TooNew => return None,
        };
        let action = HelperAction::Install(helper.target?);
        let changing = self.changing_helpers.contains(connection);
        let note = format!(
            "Copies one file to ~/.carryon/bin on {}. It runs only when Carryon uses it.",
            connection.name()
        );
        let connection = connection.clone();
        Some(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    Button::new("install-helper")
                        .primary()
                        .label(label)
                        .loading(changing)
                        .disabled(changing)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.change_helper(connection.clone(), action, cx);
                        })),
                )
                .child(note_text(note, cx)),
        )
    }

    /// The ways to undo adding a host.
    fn removal(
        &self,
        connection: Connection,
        helper: Option<HelperStatus>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let holds_vault = self
            .config
            .vault
            .as_ref()
            .is_some_and(|vault| vault.host == connection);
        let installed = helper.is_some_and(|helper| helper.state != HelperState::Missing);
        let from = connection.clone();
        let changing = self.changing_helpers.contains(&connection);
        div()
            .flex()
            .items_center()
            .gap_2()
            .when(installed, |row| {
                row.child(
                    Button::new("uninstall-helper")
                        .label("Uninstall helper")
                        .disabled(changing)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.change_helper(from.clone(), HelperAction::Uninstall, cx);
                        })),
                )
            })
            .child(
                Button::new("remove-host")
                    .label("Remove from Carryon")
                    .disabled(holds_vault)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.remove(&connection, window, cx);
                    })),
            )
            .when(holds_vault, |row| {
                row.child(note_text("The vault is on this host.", cx))
            })
    }

    fn vault_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let running = self.vault_check.running;
        let choices: Vec<_> = self
            .config
            .hosts
            .iter()
            .map(|host| {
                let connection = host.connection.clone();
                let chosen = self.vault_host.as_ref() == Some(&connection);
                Button::new(SharedString::from(format!("vault-on-{}", host.name())))
                    .label(host.name().to_string())
                    .when(chosen, ButtonVariants::primary)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.choose_vault_host(connection.clone(), cx);
                    }))
            })
            .collect();
        let current = match &self.config.vault {
            Some(vault) => format!(
                "Sessions are saved to {} on {}.",
                vault.path,
                vault.host.name()
            ),
            None => "Choose where sessions are saved. An always-on machine works best.".into(),
        };
        page()
            .child(title("Vault", "", muted))
            .child(status_line("vault-current", current, muted))
            .child(div().flex().flex_wrap().gap_2().children(choices))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(field("vault-folder", "Vault folder", &self.vault_folder))
                    .child(
                        Button::new("check-vault")
                            .primary()
                            .label(if running { "Checking" } else { "Check and use" })
                            .loading(running)
                            .disabled(self.vault_host.is_none())
                            .on_click(cx.listener(|this, _, _, cx| this.check_vault(cx))),
                    ),
            )
            .child(results(Some(&self.vault_check), cx))
            .overflow_y_scrollbar()
            .into_any_element()
    }
}

impl Render for MainWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = match self.shown_host() {
            _ if self.page == Page::Sessions => div()
                .flex_1()
                .min_h_0()
                .child(self.sessions.clone())
                .into_any_element(),
            Some(host) => self.host_page(host, cx),
            None => self.vault_page(cx),
        };
        div()
            .size_full()
            .flex()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.sidebar(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .when_some(self.problem.clone(), |column, problem| {
                        let text = if self.read_only {
                            format!("{problem}. Changes won't be saved.")
                        } else {
                            problem.to_string()
                        };
                        let color = cx.theme().danger;
                        column.child(div().p_3().child(status_line("problem", text, color)))
                    })
                    .children(self.vault_offer(cx))
                    .child(page),
            )
    }
}

fn page() -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id("page")
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .gap_4()
        .p_6()
}

fn heading(text: &'static str, color: Hsla) -> impl IntoElement {
    div().px_2().pt_1().text_xs().text_color(color).child(text)
}

fn dot(checked: &Checked, cx: &App) -> Hsla {
    match &checked.report {
        Some(report) if !checked.running => outcome_color(report.outcome(), cx),
        _ => cx.theme().muted_foreground,
    }
}

fn outcome_color(outcome: Outcome, cx: &App) -> Hsla {
    match outcome {
        Outcome::Good => cx.theme().success,
        Outcome::Warning => cx.theme().warning,
        Outcome::Bad => cx.theme().danger,
    }
}

fn results(checked: Option<&Checked>, cx: &App) -> AnyElement {
    let report = checked.and_then(|checked| checked.report.as_ref());
    let Some(report) = report else {
        return div().into_any_element();
    };
    let last = report.checks.len().saturating_sub(1);
    div()
        .rounded_lg()
        .border_1()
        .border_color(cx.theme().border)
        .children(
            report
                .checks
                .iter()
                .enumerate()
                .map(|(i, check)| result(check, i == last, cx)),
        )
        .into_any_element()
}

/// One check. The word beside it says what the colour does.
fn result(check: &Check, last: bool, cx: &App) -> impl IntoElement {
    let muted = cx.theme().muted_foreground;
    let word = match check.outcome {
        Outcome::Good => "OK",
        Outcome::Warning => "Note",
        Outcome::Bad => "Problem",
    };
    div()
        .id(SharedString::from(format!("check-{}", check.name)))
        .aria_label(format!("{}: {word}. {}", check.name, check.detail))
        .test_support()
        .flex()
        .gap_3()
        .px_4()
        .py_2p5()
        .text_sm()
        .when(!last, |row| {
            row.border_b_1().border_color(cx.theme().border)
        })
        .child(
            div()
                .w(px(64.))
                .flex_none()
                .text_color(outcome_color(check.outcome, cx))
                .child(word),
        )
        .child(div().w(px(110.)).flex_none().child(check.name))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(check.detail.clone())
                .when_some(check.fix.clone(), |column, fix| {
                    column.child(div().text_color(muted).child(fix))
                }),
        )
}
