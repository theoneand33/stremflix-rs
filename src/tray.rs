//! Tray icon with Show/Hide, Play/Pause and Quit. Linux speaks StatusNotifierItem over D-Bus
//! (ksni on zbus, no GTK); Windows and macOS use tray-icon. Clicks go to `on`, from any thread.

use crate::i18n::{mark, tr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Toggle,
    PlayPause,
    Quit,
}

const ITEMS: [(Action, &str); 3] = [(Action::Toggle, mark("Show/Hide")), (Action::PlayPause, mark("Play/Pause")), (Action::Quit, mark("Quit"))];
const SIZE: u32 = 64;

pub struct Tray {
    up: Arc<AtomicBool>,
    /// Set once the service runs.
    #[cfg(target_os = "linux")]
    service: Arc<std::sync::OnceLock<ksni::Handle<Sni>>>,
    #[cfg(any(windows, target_os = "macos"))]
    _icon: tray_icon::TrayIcon,
    /// In the order of `ITEMS`.
    #[cfg(any(windows, target_os = "macos"))]
    items: Vec<tray_icon::menu::MenuItem>,
}

impl Tray {
    /// A tray host shows the icon, so a hidden window can be brought back.
    pub fn is_up(&self) -> bool {
        self.up.load(Ordering::Relaxed)
    }

    /// Show the menu in the language chosen since.
    #[cfg(target_os = "linux")]
    pub fn relabel(&self, rt: &tokio::runtime::Runtime) {
        if let Some(service) = self.service.get().cloned() {
            // An update without changes: ksni asks for the menu again and sends what differs.
            rt.spawn(async move { service.update(|_| ()).await });
        }
    }

    /// Show the menu in the language chosen since. Call on the main thread.
    #[cfg(any(windows, target_os = "macos"))]
    pub fn relabel(&self, _rt: &tokio::runtime::Runtime) {
        for (item, (_, label)) in self.items.iter().zip(ITEMS) {
            item.set_text(tr(label));
        }
    }

    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    pub fn relabel(&self, _rt: &tokio::runtime::Runtime) {}
}

/// The app icon scaled to tray size, as RGBA.
fn pixels(png: &[u8]) -> Option<Vec<u8>> {
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?;
    Some(img.resize_exact(SIZE, SIZE, image::imageops::FilterType::Triangle).into_rgba8().into_raw())
}

/// RGBA to the ARGB32 (big-endian) pixels StatusNotifierItem wants.
#[cfg(any(target_os = "linux", test))]
fn argb(rgba: &[u8]) -> Vec<u8> {
    rgba.as_chunks::<4>().0.iter().flat_map(|&[r, g, b, a]| [a, r, g, b]).collect()
}

#[cfg(target_os = "linux")]
struct Sni {
    icon: Vec<u8>,
    on: Arc<dyn Fn(Action) + Send + Sync>,
    up: Arc<AtomicBool>,
}

#[cfg(target_os = "linux")]
impl ksni::Tray for Sni {
    fn id(&self) -> String {
        "stremflix-rs".into()
    }
    fn title(&self) -> String {
        "Stremflix-rs".into()
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![ksni::Icon { width: SIZE as i32, height: SIZE as i32, data: self.icon.clone() }]
    }
    fn activate(&mut self, _x: i32, _y: i32, _xdg_token: Option<String>) {
        (self.on)(Action::Toggle)
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        ITEMS.into_iter().map(|(a, label)| ksni::menu::StandardItem { label: tr(label).into(), activate: Box::new(move |t: &mut Self, _xdg_token| (t.on)(a)), ..Default::default() }.into()).collect()
    }
    fn tray_available(&self) {
        self.up.store(true, Ordering::Relaxed);
    }
    fn tray_unavailable(&self, _reason: ksni::Error) -> bool {
        self.up.store(false, Ordering::Relaxed);
        true // keep running: the host may come back (e.g. a shell restart)
    }
}

/// Starts the tray in the background. Without D-Bus or a tray host it logs and stays down.
#[cfg(target_os = "linux")]
pub fn spawn(rt: &tokio::runtime::Runtime, png: &[u8], on: impl Fn(Action) + Send + Sync + 'static) -> Option<Tray> {
    use ksni::TrayMethods;
    let up = Arc::new(AtomicBool::new(false));
    let sni = Sni { icon: argb(&pixels(png).unwrap_or_default()), on: Arc::new(on), up: up.clone() };
    let service = Arc::new(std::sync::OnceLock::new());
    let (flag, started) = (up.clone(), service.clone());
    rt.spawn(async move {
        match sni.spawn().await {
            Ok(handle) => {
                flag.store(true, Ordering::Relaxed);
                let _ = started.set(handle);
            }
            Err(e) => crate::elog!("tray: {e}"),
        }
    });
    Some(Tray { up, service })
}

/// Builds the tray icon; call on the main thread once the event loop runs. A failure logs and stays down.
#[cfg(any(windows, target_os = "macos"))]
pub fn spawn(_rt: &tokio::runtime::Runtime, png: &[u8], on: impl Fn(Action) + Send + Sync + 'static) -> Option<Tray> {
    use tray_icon::menu::{Menu, MenuEvent, MenuItem};
    use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    let menu = Menu::new();
    let (mut ids, mut items) = (Vec::new(), Vec::new());
    for (a, label) in ITEMS {
        let item = MenuItem::new(tr(label), true, None);
        ids.push((item.id().clone(), a));
        if let Err(e) = menu.append(&item) {
            crate::elog!("tray menu: {e}");
        }
        items.push(item);
    }
    let on = Arc::new(on);
    let on2 = on.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
        if let Some((_, a)) = ids.iter().find(|(id, _)| *id == e.id) {
            on(*a)
        }
    })));
    TrayIconEvent::set_event_handler(Some(move |e| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
            on2(Action::Toggle)
        }
    }));
    let mut b = TrayIconBuilder::new().with_menu(Box::new(menu)).with_menu_on_left_click(false).with_tooltip("Stremflix-rs");
    if let Some(icon) = pixels(png).and_then(|p| tray_icon::Icon::from_rgba(p, SIZE, SIZE).ok()) {
        b = b.with_icon(icon);
    }
    b.build().inspect_err(|e| crate::elog!("tray: {e}")).ok().map(|icon| Tray { up: Arc::new(AtomicBool::new(true)), _icon: icon, items })
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub fn spawn(_rt: &tokio::runtime::Runtime, _png: &[u8], _on: impl Fn(Action) + Send + Sync + 'static) -> Option<Tray> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_is_tray_sized_argb() {
        assert_eq!(argb(&[1, 2, 3, 4, 5, 6, 7, 8]), [4, 1, 2, 3, 8, 5, 6, 7]);
        let px = pixels(include_bytes!("../assets/icon.png")).unwrap();
        assert_eq!(px.len(), (SIZE * SIZE * 4) as usize);
    }
}
