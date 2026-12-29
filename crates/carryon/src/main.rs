// Release builds are a windowed app on Windows, with no console behind them.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{path::PathBuf, sync::Arc};

use carryon::{
    Request,
    backend::RealMachines,
    instance,
    main_window::{self, MainWindow},
    tray,
    update::{self, State, Updater, Updates},
};
use futures::{FutureExt as _, StreamExt as _, channel::mpsc};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, AsyncApp, Bounds, QuitMode, TitlebarOptions, WindowBounds,
    WindowOptions, px, size,
};

/// Keeps settings in this folder instead of the user's, for trying things out.
const DATA_DIR_VARIABLE: &str = "CARRYON_DATA_DIR";

fn main() {
    // First: it may run a step of an install or uninstall here and exit, or
    // restart into a release that was downloaded.
    velopack::VelopackApp::build().run();
    // Windows can't replace a folder a program works from.
    if let Some(home) = dirs::home_dir() {
        let _ = std::env::set_current_dir(home);
    }
    let folder = std::env::var_os(DATA_DIR_VARIABLE)
        .map(PathBuf::from)
        .or_else(|| Some(dirs::config_dir()?.join("carryon")));
    let Some(folder) = folder else {
        fail(&format!(
            "can't find where to keep its settings. Set {DATA_DIR_VARIABLE}."
        ));
    };
    let (sender, requests) = mpsc::unbounded();
    let show = sender.clone();
    let instance = instance::claim(&folder, move || {
        // Fails only once the app is quitting.
        let _ = show.unbounded_send(Request::Open);
    });
    let _instance = match instance {
        Ok(Some(instance)) => instance,
        Ok(None) => return,
        Err(e) => fail(&format!("can't start: {e}")),
    };

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let settings = folder.join("settings.json");
            cx.spawn(async move |cx| {
                run(settings, sender, requests, cx).await;
                // The tray icon has gone by now. Windows leaves it behind if the
                // program just ends.
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}

fn fail(problem: &str) -> ! {
    eprintln!("Carryon {problem}");
    std::process::exit(1);
}

/// Opens the window, then does what the tray and later starts ask, until Quit.
async fn run(
    settings: PathBuf,
    sender: mpsc::UnboundedSender<Request>,
    mut requests: mpsc::UnboundedReceiver<Request>,
    cx: &mut AsyncApp,
) {
    let updater = Updater::new();
    let (found, mut news) = mpsc::unbounded();
    let (check, checks) = mpsc::unbounded();
    let state = match updater.clone() {
        Some(updater) => {
            look_for_updates(updater, found, checks, cx);
            State::Checking
        }
        None => State::Unsupported,
    };
    let show = |state, cx: &mut AsyncApp| {
        let requests = sender.clone();
        cx.update(|cx| cx.set_global(Updates { state, requests }));
    };
    show(state, cx);
    let mut window = open_window(settings.clone(), cx).await;
    let scale = window
        .update(cx, |_, window, _| window.scale_factor())
        .unwrap_or(1.);
    // With a tray icon, closing the window leaves Carryon running there.
    // Without one, nothing would be left to reach it by.
    let tray = match tray::start(scale, sender.clone()) {
        Ok(tray) => {
            cx.update(|cx| cx.set_quit_mode(QuitMode::Explicit));
            Some(tray)
        }
        Err(e) => {
            eprintln!("Carryon has no tray icon: {e}");
            cx.update(|cx| cx.set_quit_mode(QuitMode::LastWindowClosed));
            None
        }
    };
    let mut ready = None;
    loop {
        let request = futures::select_biased! {
            news = news.select_next_some() => {
                let state = match news {
                    News::State(state) => state,
                    News::Downloaded(update) => {
                        let version = update.TargetFullRelease.Version.clone();
                        if let Some(tray) = &tray {
                            tray.offer_update(&version);
                        }
                        ready = Some(update);
                        State::Ready(version)
                    }
                };
                show(state, cx);
                continue;
            }
            request = requests.next() => request,
        };
        let Some(request) = request else { break };
        match request {
            // Fails once a release is downloaded, when there is nothing to do.
            Request::CheckForUpdates => {
                let _ = check.unbounded_send(());
            }
            Request::Update => {
                let (Some(updater), Some(update)) = (&updater, &ready) else {
                    continue;
                };
                match updater.apply_after_exit(update) {
                    Ok(()) => break,
                    // The next start tries again.
                    Err(e) => eprintln!("Carryon can't start the update: {e}"),
                }
            }
            Request::Open => {
                let shown = window.update(cx, |_, window, _| window.activate_window());
                if shown.is_err() {
                    window = open_window(settings.clone(), cx).await;
                }
            }
            Request::Quit => break,
        }
    }
}

/// What looking for a newer release came to.
enum News {
    State(State),
    Downloaded(Box<velopack::UpdateInfo>),
}

/// Looks for a newer release now, every few hours and at each of `checks`,
/// until one is downloaded.
fn look_for_updates(
    updater: Updater,
    found: mpsc::UnboundedSender<News>,
    mut checks: mpsc::UnboundedReceiver<()>,
    cx: &AsyncApp,
) {
    let executor = cx.background_executor().clone();
    cx.background_executor()
        .spawn(async move {
            // Fails only once the app is quitting.
            let tell = |news| {
                let _ = found.unbounded_send(news);
            };
            loop {
                tell(News::State(State::Checking));
                let fetched =
                    updater.fetch(|version| tell(News::State(State::Downloading(version))));
                match fetched {
                    Ok(Some(update)) => {
                        tell(News::Downloaded(update));
                        return;
                    }
                    Ok(None) => tell(News::State(State::UpToDate)),
                    // Such as being offline. The next check tries again.
                    Err(e) => {
                        eprintln!("Carryon can't look for updates: {e}");
                        tell(News::State(State::Failed));
                    }
                }
                let mut wait = executor.timer(update::CHECK_EVERY).fuse();
                futures::select_biased! {
                    asked = checks.next() => if asked.is_none() { return },
                    () = wait => {}
                }
            }
        })
        .detach();
}

async fn open_window(settings: PathBuf, cx: &mut AsyncApp) -> AnyWindowHandle {
    let opening = cx.update(|cx| {
        let bounds = Bounds::centered(None, size(px(1040.), px(700.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            // Room for a session's title beside all its buttons. Half of a 2560
            // pixel screen at 150% is still wider.
            window_min_size: Some(size(px(840.), px(480.))),
            titlebar: Some(TitlebarOptions {
                title: Some("Carryon".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, move |window, cx| {
            main_window::apply_theme(window, cx);
            cx.new(|cx| MainWindow::new(settings, Arc::new(RealMachines), window, cx))
        })
    });
    match opening.await {
        Ok((window, _)) => window,
        Err(e) => fail(&format!("can't open its window: {e:#}")),
    }
}
