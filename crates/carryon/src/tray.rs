//! The tray icon: a click opens Carryon, and its menu opens, updates or
//! quits it.

use futures::channel::mpsc::UnboundedSender;

use crate::Request;

/// The name and version, as the tray shows them.
#[cfg(any(windows, target_os = "macos"))]
const VERSION: &str = concat!("Carryon ", env!("CARGO_PKG_VERSION"));

/// The icon in the tray, for as long as this is kept.
pub struct Tray {
    #[cfg(any(windows, target_os = "macos"))]
    _icon: tray_icon::TrayIcon,
    #[cfg(any(windows, target_os = "macos"))]
    menu: tray_icon::menu::Menu,
}

/// The menu item that restarts into a downloaded release.
#[cfg(any(windows, target_os = "macos"))]
const UPDATE: &str = "update";

impl Tray {
    /// Offers to restart into `version`, under Open.
    #[cfg(any(windows, target_os = "macos"))]
    pub fn offer_update(&self, version: &str) {
        let label = format!("Restart to update to {version}");
        let item = tray_icon::menu::MenuItem::with_id(UPDATE, label, true, None);
        // The window offers it too.
        if let Err(e) = self.menu.insert(&item, 1) {
            eprintln!("Carryon can't add to its tray menu: {e}");
        }
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    pub fn offer_update(&self, _: &str) {}
}

/// Puts the icon in the tray. `scale` is the display's, such as 1.5. Fails
/// where there is no tray, which on Linux is everywhere for now.
#[cfg(any(windows, target_os = "macos"))]
pub fn start(scale: f32, requests: UnboundedSender<Request>) -> Result<Tray, String> {
    use std::sync::Arc;

    use tray_icon::{
        MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
        menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
    };

    let open = MenuItem::new("Open Carryon", true, None);
    let quit = MenuItem::new("Quit Carryon", true, None);
    // Only to be read.
    let version = MenuItem::new(VERSION, false, None);
    let menu = Menu::with_items(&[
        &open,
        &PredefinedMenuItem::separator(),
        &quit,
        &PredefinedMenuItem::separator(),
        &version,
    ])
    .map_err(|e| e.to_string())?;

    // A send fails only once the app is quitting.
    let from_icon = requests.clone();
    TrayIconEvent::set_event_handler(Some(move |event| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            let _ = from_icon.unbounded_send(Request::Open);
        }
    }));
    let (open, quit) = (open.id().clone(), quit.id().clone());
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        let request = if event.id == open {
            Request::Open
        } else if event.id == quit {
            Request::Quit
        } else if event.id == UPDATE {
            Request::Update
        } else {
            return;
        };
        let _ = requests.unbounded_send(request);
    })));

    let icon = TrayIconBuilder::new()
        .with_tooltip(VERSION)
        .with_icon(image(scale).map_err(|e| e.to_string())?)
        .with_menu(Box::new(menu.clone()))
        .with_menu_on_left_click(cfg!(target_os = "macos"))
        .build()
        .map_err(|e| e.to_string())?;
    Ok(Tray { _icon: icon, menu })
}

/// The program's own icon, in the size the tray shows, so Windows doesn't
/// shrink a larger one.
#[cfg(windows)]
fn image(scale: f32) -> Result<tray_icon::Icon, tray_icon::BadIcon> {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "display scales are small and positive"
    )]
    let size = (16. * scale).round() as u32;
    tray_icon::Icon::from_resource(1, Some((size, size)))
}

#[cfg(target_os = "macos")]
fn image(_: f32) -> Result<tray_icon::Icon, tray_icon::BadIcon> {
    tray_icon::Icon::from_rgba(include_bytes!("../assets/tray.rgba").to_vec(), 64, 64)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn start(_: f32, _: UnboundedSender<Request>) -> Result<Tray, String> {
    Err("not supported here yet".into())
}
