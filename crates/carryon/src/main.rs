// Release builds are a windowed app on Windows, with no console behind them.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{path::PathBuf, sync::Arc};

use carryon::{
    Request,
    backend::RealMachines,
    instance,
    main_window::{self, MainWindow},
    tray,
    update::{self, Updater},
};
use futures::{StreamExt as _, channel::mpsc};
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
    let (found, mut downloaded) = mpsc::unbounded();
    if let Some(updater) = updater.clone() {
        look_for_updates(updater, found, cx);
    }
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
            update = downloaded.select_next_some() => {
                let version = update.TargetFullRelease.Version.clone();
                if let Some(tray) = &tray {
                    tray.offer_update(&version);
                }
                let requests = sender.clone();
                cx.update(|cx| cx.set_global(update::Ready { version, requests }));
                ready = Some(update);
                continue;
            }
            request = requests.next() => request,
        };
        let Some(request) = request else { break };
        match request {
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

/// Looks for a newer release now and every few hours, until one is downloaded.
fn look_for_updates(
    updater: Updater,
    found: mpsc::UnboundedSender<Box<velopack::UpdateInfo>>,
    cx: &AsyncApp,
) {
    let executor = cx.background_executor().clone();
    cx.background_executor()
        .spawn(async move {
            loop {
                match updater.fetch() {
                    Ok(Some(update)) => {
                        // Fails only once the app is quitting.
                        let _ = found.unbounded_send(update);
                        return;
                    }
                    Ok(None) => {}
                    // Such as being offline. The next check tries again.
                    Err(e) => eprintln!("Carryon can't look for updates: {e}"),
                }
                executor.timer(update::CHECK_EVERY).await;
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
