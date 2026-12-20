// System tray icon, in-place DBusMenu updates, anti-flicker status hysteresis,
// and GNOME AppIndicator helper.
use crate::audio::Status;
use crate::state::{App, MenuEntry};
use std::cell::RefCell;
use std::process::Command;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant};
use tray_icon::menu::{CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

const IDLE_PNG: &[u8] = include_bytes!("../icons/tray-idle.png");
const RECORDING_PNG: &[u8] = include_bytes!("../icons/tray-recording.png");
const TRANSCRIBING_PNG: &[u8] = include_bytes!("../icons/tray-transcribing.png");
const DOWNLOADING_PNG: &[u8] = include_bytes!("../icons/tray-downloading.png");

enum TrayItem {
    Plain(MenuItem),
    Check(CheckMenuItem),
    Separator(PredefinedMenuItem),
}

struct TrayShell {
    tray: TrayIcon,
    entries: Vec<MenuEntry>,
    items: Vec<TrayItem>,
    icons: StatusIcons,
}

struct StatusIcons {
    idle: Icon,
    recording: Icon,
    transcribing: Icon,
    downloading: Icon,
}

impl StatusIcons {
    fn load() -> Self {
        Self {
            idle: decode_png_icon(IDLE_PNG),
            recording: decode_png_icon(RECORDING_PNG),
            transcribing: decode_png_icon(TRANSCRIBING_PNG),
            downloading: decode_png_icon(DOWNLOADING_PNG),
        }
    }

    fn for_status(&self, status: Status) -> (Icon, &'static str) {
        match status {
            Status::Idle => (self.idle.clone(), "Talkist"),
            Status::Recording => (self.recording.clone(), "Recording..."),
            Status::Transcribing => (self.transcribing.clone(), "Transcribing..."),
            Status::Downloading => (self.downloading.clone(), "Downloading speech model..."),
        }
    }
}

thread_local! {
    static TRAY: RefCell<Option<TrayShell>> = const { RefCell::new(None) };
}

fn decode_png_icon(bytes: &[u8]) -> Icon {
    let mut decoder = png::Decoder::new(bytes);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().expect("bundled tray PNG must be valid");
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).expect("failed to decode tray PNG");
    let raw = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => raw
            .chunks_exact(3)
            .flat_map(|px| [px[0], px[1], px[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => raw
            .chunks_exact(2)
            .flat_map(|px| [px[0], px[0], px[0], px[1]])
            .collect(),
        png::ColorType::Grayscale => raw
            .iter()
            .flat_map(|&g| [g, g, g, 255])
            .collect(),
        other => panic!("unsupported tray PNG color type: {other:?}"),
    };
    Icon::from_rgba(rgba, info.width, info.height).expect("valid RGBA tray icon")
}

fn build_menu(entries: &[MenuEntry]) -> (Menu, Vec<TrayItem>) {
    let mut items = Vec::with_capacity(entries.len());
    for e in entries {
        items.push(match (e.id, e.checked) {
            ("separator", _) => TrayItem::Separator(PredefinedMenuItem::separator()),
            (_, Some(checked)) => {
                TrayItem::Check(CheckMenuItem::with_id(e.id, &e.label, e.enabled, checked, None))
            }
            _ => TrayItem::Plain(MenuItem::with_id(e.id, &e.label, e.enabled, None)),
        });
    }
    let refs: Vec<&dyn IsMenuItem> = items
        .iter()
        .map(|item| -> &dyn IsMenuItem {
            match item {
                TrayItem::Plain(m) => m,
                TrayItem::Check(m) => m,
                TrayItem::Separator(m) => m,
            }
        })
        .collect();
    let menu = Menu::with_items(&refs).expect("failed to build tray menu");
    (menu, items)
}

/// Initialize the system tray icon on the GTK main thread.
pub fn init(app: Arc<App>, files_ready: bool) {
    let entries = app.menu_entries();
    let (menu, items) = build_menu(&entries);
    let icons = StatusIcons::load();
    let initial_status = if files_ready {
        Status::Idle
    } else {
        Status::Downloading
    };
    let (initial_icon, initial_tooltip) = icons.for_status(initial_status);

    let mut builder = TrayIconBuilder::new()
        .with_id("main")
        .with_icon(initial_icon)
        .with_tooltip(initial_tooltip)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(true);

    // Inside Flatpak, /tmp and $XDG_RUNTIME_DIR/tray-icon are isolated from
    // the host shell; write icons into $XDG_CACHE_HOME where both see them.
    if let Some(cache_dir) = dirs::cache_dir() {
        let tray_dir = cache_dir.join("talkist/tray-icon");
        if std::fs::create_dir_all(&tray_dir).is_ok() {
            builder = builder.with_temp_dir_path(tray_dir);
        }
    }

    match builder.build() {
        Ok(tray) => {
            TRAY.with(|cell| {
                *cell.borrow_mut() = Some(TrayShell {
                    tray,
                    entries,
                    items,
                    icons,
                });
            });
        }
        Err(e) => eprintln!("tray icon unavailable: {e}"),
    }

    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let id = event.id.0;
        let app = app.clone();
        glib::MainContext::default().invoke(move || {
            app.handle_menu_action(&id);
        });
    }));
}

/// Tear down the system tray icon on the GTK main thread before exiting or
/// relaunching.
pub fn shutdown() {
    TRAY.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

/// Refresh the tray menu on the GTK main thread. Mutates existing items in
/// place when row IDs match; rebuilds DBusMenu only on structural changes.
pub fn sync_menu(entries: &[MenuEntry]) {
    TRAY.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(shell) = guard.as_mut() else { return };

        if shell
            .entries
            .iter()
            .map(|e| e.id)
            .eq(entries.iter().map(|e| e.id))
        {
            for ((item, old), new) in shell.items.iter().zip(&shell.entries).zip(entries) {
                if old == new {
                    continue;
                }
                match item {
                    TrayItem::Plain(m) => {
                        m.set_text(&new.label);
                        m.set_enabled(new.enabled);
                    }
                    TrayItem::Check(m) => {
                        m.set_text(&new.label);
                        m.set_checked(new.checked.unwrap_or(false));
                    }
                    TrayItem::Separator(_) => {}
                }
            }
            shell.entries = entries.to_vec();
            return;
        }

        let (menu, items) = build_menu(entries);
        shell.tray.set_menu(Some(Box::new(menu)));
        shell.entries = entries.to_vec();
        shell.items = items;
    });
}

fn set_status_on_main_thread(status: Status) {
    glib::MainContext::default().invoke(move || {
        TRAY.with(|cell| {
            let guard = cell.borrow();
            let Some(shell) = guard.as_ref() else { return };
            let (icon, tooltip) = shell.icons.for_status(status);
            let _ = shell.tray.set_icon(Some(icon));
            let _ = shell.tray.set_tooltip(Some(tooltip));
        });
    });
}

/// Anti-flicker state machine for the tray icon: delays `Transcribing` by
/// 150 ms so fast recognitions never flicker, and holds it for at least 400 ms
/// once shown.
struct StatusHysteresis {
    displayed: Status,
    pending: Option<(Status, Instant)>,
    transcribing_since: Option<Instant>,
}

impl StatusHysteresis {
    const TRANSCRIBING_DELAY: Duration = Duration::from_millis(150);
    const MIN_TRANSCRIBING_TIME: Duration = Duration::from_millis(400);

    fn new(initial: Status) -> Self {
        Self {
            displayed: initial,
            pending: None,
            transcribing_since: None,
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.pending.map(|(_, d)| d)
    }

    fn on_status(&mut self, status: Status, now: Instant) -> Option<Status> {
        match status {
            Status::Recording | Status::Downloading => {
                self.pending = None;
                self.transcribing_since = None;
                if self.displayed != status {
                    self.displayed = status;
                    return Some(status);
                }
            }
            Status::Transcribing => {
                if self.displayed != Status::Transcribing {
                    self.pending = Some((status, now + Self::TRANSCRIBING_DELAY));
                }
            }
            Status::Idle => {
                if matches!(self.pending, Some((Status::Transcribing, _))) {
                    self.pending = None;
                    self.transcribing_since = None;
                } else if self.displayed == Status::Transcribing {
                    let deadline =
                        self.transcribing_since.unwrap_or(now) + Self::MIN_TRANSCRIBING_TIME;
                    if deadline > now {
                        self.pending = Some((status, deadline));
                        return None;
                    }
                } else {
                    self.pending = None;
                }
                if self.displayed != status {
                    self.displayed = status;
                    return Some(status);
                }
            }
        }
        None
    }

    fn on_timeout(&mut self, now: Instant) -> Option<Status> {
        let (status, _) = self.pending.take()?;
        self.displayed = status;
        self.transcribing_since = (status == Status::Transcribing).then_some(now);
        Some(status)
    }
}

pub fn spawn_status_loop(rx: Receiver<Status>, initial: Status) {
    std::thread::Builder::new()
        .name("tray-status".into())
        .spawn(move || {
            let mut sm = StatusHysteresis::new(initial);
            loop {
                let next = if let Some(deadline) = sm.next_deadline() {
                    match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                        Ok(s) => sm.on_status(s, Instant::now()),
                        Err(RecvTimeoutError::Timeout) => sm.on_timeout(Instant::now()),
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                } else {
                    match rx.recv() {
                        Ok(s) => sm.on_status(s, Instant::now()),
                        Err(_) => break,
                    }
                };
                if let Some(status) = next {
                    set_status_on_main_thread(status);
                }
            }
        })
        .expect("failed to spawn tray status thread");
}

// ---- GNOME AppIndicator check ----------------------------------------------

const APPINDICATOR_UUIDS: &[&str] = &[
    "appindicatorsupport@rgcjonas.gmail.com",
    "ubuntu-appindicators@ubuntu.com",
];
const INSTALL_UUID: &str = "appindicatorsupport@rgcjonas.gmail.com";

/// On GNOME Shell, enable an installed AppIndicator extension or prompt the
/// shell to install one so Talkist doesn't launch without a visible tray icon.
pub fn ensure_tray_support() {
    if crate::portal::is_flatpak() {
        return;
    }
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    if !desktop.contains("GNOME") || watcher_present() {
        return;
    }
    for uuid in APPINDICATOR_UUIDS {
        if extension_known(uuid) {
            let _ = Command::new("gnome-extensions")
                .args(["enable", uuid])
                .output();
            sleep(Duration::from_millis(500));
            if watcher_present() {
                return;
            }
        }
    }
    let _ = Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            "org.gnome.Shell.Extensions",
            "--object-path",
            "/org/gnome/Shell/Extensions",
            "--method",
            "org.gnome.Shell.Extensions.InstallRemoteExtension",
            INSTALL_UUID,
        ])
        .output();
}

/// True when a StatusNotifier host is running on the session bus.
pub fn watcher_present() -> bool {
    Command::new("busctl")
        .args(["--user", "list"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("StatusNotifierWatcher"))
        .unwrap_or(false)
}

fn extension_known(uuid: &str) -> bool {
    Command::new("gnome-extensions")
        .args(["info", uuid])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_transcribe_never_flickers() {
        let t0 = Instant::now();
        let mut sm = StatusHysteresis::new(Status::Idle);
        assert_eq!(sm.on_status(Status::Recording, t0), Some(Status::Recording));
        assert_eq!(
            sm.on_status(Status::Transcribing, t0 + Duration::from_millis(100)),
            None
        );
        // Idle arrives within 150ms -> skip Transcribing completely.
        assert_eq!(
            sm.on_status(Status::Idle, t0 + Duration::from_millis(180)),
            Some(Status::Idle)
        );
        assert!(sm.next_deadline().is_none());
    }

    #[test]
    fn slow_transcribe_holds_for_minimum_duration() {
        let t0 = Instant::now();
        let mut sm = StatusHysteresis::new(Status::Idle);
        assert_eq!(sm.on_status(Status::Transcribing, t0), None);
        let t1 = t0 + StatusHysteresis::TRANSCRIBING_DELAY;
        assert_eq!(sm.on_timeout(t1), Some(Status::Transcribing));
        // Idle arrives 100ms later -> deferred until 400ms minimum passes.
        assert_eq!(
            sm.on_status(Status::Idle, t1 + Duration::from_millis(100)),
            None
        );
        assert!(sm.next_deadline().is_some());
        assert_eq!(
            sm.on_timeout(t1 + StatusHysteresis::MIN_TRANSCRIBING_TIME),
            Some(Status::Idle)
        );
    }

    #[test]
    fn bundled_tray_icons_decode_cleanly() {
        let _ = decode_png_icon(IDLE_PNG);
        let _ = decode_png_icon(RECORDING_PNG);
        let _ = decode_png_icon(TRANSCRIBING_PNG);
        let _ = decode_png_icon(DOWNLOADING_PNG);
    }
}
