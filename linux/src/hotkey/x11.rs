// X11 global hotkey registration and CapsLock suppression via `global-hotkey`
// and Xlib.
use super::DEFAULT_HOTKEY;
use crate::audio::Cmd;
use crate::state::App;
use global_hotkey::hotkey::{Code, HotKey};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::sync::{Arc, Mutex};

pub struct X11Hotkey {
    manager: GlobalHotKeyManager,
    active: Mutex<Option<HotKey>>,
}

impl X11Hotkey {
    pub fn init(app: Arc<App>, configured: &str) -> Option<Self> {
        let manager = match GlobalHotKeyManager::new() {
            Ok(m) => m,
            Err(e) => {
                eprintln!("failed to initialize X11 hotkey manager: {e}");
                return None;
            }
        };

        let instance = Self {
            manager,
            active: Mutex::new(None),
        };

        let active_key = instance.register_startup(configured, &app);
        *instance.active.lock().unwrap() = active_key;

        let active_for_cb = Arc::new(Mutex::new(active_key));
        let app_for_cb = app.clone();
        // Keep an atomic/shared view of whether CapsLock is bound via app config.
        let _ = active_for_cb;
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            let is_caps = app_for_cb
                .configured_hotkey()
                .parse::<HotKey>()
                .map(|hk| hk.key == Code::CapsLock)
                .unwrap_or(false);
            if is_caps {
                suppress_caps_lock();
            }
            let cmd = match event.state() {
                HotKeyState::Pressed => Cmd::Start,
                HotKeyState::Released => Cmd::StopSend,
            };
            app_for_cb.send_audio_cmd(cmd);
        }));

        Some(instance)
    }

    fn register_startup(&self, configured: &str, app: &App) -> Option<HotKey> {
        if let Ok(hk) = configured.parse::<HotKey>() {
            match self.manager.register(hk) {
                Ok(()) => {
                    if hk.key == Code::CapsLock {
                        suppress_caps_lock();
                    }
                    return Some(hk);
                }
                Err(e) => {
                    eprintln!("failed to register hotkey {configured:?} ({e}); falling back to {DEFAULT_HOTKEY}");
                }
            }
        } else {
            eprintln!("invalid hotkey {configured:?} in config; falling back to {DEFAULT_HOTKEY}");
        }

        let fallback: HotKey = DEFAULT_HOTKEY
            .parse()
            .expect("default hotkey must be valid");
        if let Err(e) = self.manager.register(fallback) {
            eprintln!("failed to register fallback hotkey {DEFAULT_HOTKEY}: {e}");
            None
        } else {
            app.set_config_hotkey(DEFAULT_HOTKEY);
            Some(fallback)
        }
    }

    /// Temporarily ungrab the active hotkey so the settings window can capture
    /// that key cleanly.
    pub fn begin_capture(&self) {
        if let Some(hk) = self.active.lock().unwrap().take() {
            let _ = self.manager.unregister(hk);
        }
    }

    /// Re-grab `configured` if capture was cancelled.
    pub fn cancel_capture(&self, configured: &str) -> Result<(), String> {
        let mut active = self.active.lock().unwrap();
        if active.is_some() {
            return Ok(());
        }
        if let Ok(hk) = configured.parse::<HotKey>() {
            self.manager.register(hk).map_err(|e| e.to_string())?;
            *active = Some(hk);
        }
        Ok(())
    }

    /// Register `new_hotkey`, falling back to `old_hotkey` on error.
    pub fn set_hotkey(&self, old_hotkey: &str, new_hotkey: &str) -> Result<(), String> {
        let old = old_hotkey
            .parse::<HotKey>()
            .or_else(|_| DEFAULT_HOTKEY.parse::<HotKey>())
            .map_err(|e| e.to_string())?;
        let new = new_hotkey.parse::<HotKey>().map_err(|_| {
            let _ = self.restore(old);
            "Key not supported".to_string()
        })?;

        let mut active = self.active.lock().unwrap();
        if let Some(prev) = active.take() {
            if prev.id() != new.id() {
                let _ = self.manager.unregister(prev);
            } else {
                *active = Some(prev);
                if new.key == Code::CapsLock {
                    suppress_caps_lock();
                }
                return Ok(());
            }
        }

        if let Err(e) = self.manager.register(new) {
            let _ = self.manager.register(old);
            *active = Some(old);
            return Err(format!("Could not bind key ({e})"));
        }

        *active = Some(new);
        if new.key == Code::CapsLock {
            suppress_caps_lock();
        }
        Ok(())
    }

    fn restore(&self, hk: HotKey) -> Result<(), String> {
        let mut active = self.active.lock().unwrap();
        if active.is_none() {
            self.manager.register(hk).map_err(|e| e.to_string())?;
            *active = Some(hk);
        }
        Ok(())
    }
}

/// The X server toggles the Lock modifier for CapsLock even when grabbed as a
/// global shortcut. Reset the lock state on each event so CapsLock behaves as
/// a pure push-to-talk key while assigned.
fn suppress_caps_lock() {
    use x11_dl::xlib::Xlib;

    const XKB_USE_CORE_KBD: std::os::raw::c_uint = 0x0100;
    const LOCK_MASK: std::os::raw::c_uint = 0x02;

    thread_local! {
        static XLIB: Option<Xlib> = Xlib::open().ok();
    }

    XLIB.with(|xlib| {
        let Some(xlib) = xlib else { return };
        unsafe {
            let display = (xlib.XOpenDisplay)(std::ptr::null());
            if display.is_null() {
                return;
            }
            (xlib.XkbLockModifiers)(display, XKB_USE_CORE_KBD, LOCK_MASK, 0);
            (xlib.XCloseDisplay)(display);
        }
    });
}
