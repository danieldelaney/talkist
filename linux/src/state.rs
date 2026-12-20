// Cohesive application state and lifecycle orchestration.
//
// All mutable UI/runtime state lives behind one `Mutex<MutableState>`. Any
// thread may mutate it and call `app.reconcile()`, which coalesces refreshes
// onto GTK's main loop to update the tray menu and native windows in place.
use crate::asr;
use crate::audio::{self, Cmd, Status};
use crate::config::Config;
use crate::hotkey;
use crate::hotkey::hyprland;
use crate::hotkey::portal::{PortalHandle, PortalMsg};
use crate::hotkey::x11::X11Hotkey;
use crate::model;
use crate::paste::WaylandPasteHandle;
use crate::portal;
use crate::updater::{self, UpdateManifest};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Default, PartialEq, Eq)]
pub struct ModelState {
    pub ready: bool,
    pub in_flight: bool,
    pub status_text: Option<String>,
    pub progress: Option<u8>,
    pub error_text: Option<String>,
    pub error_detail: Option<String>,
}

/// One row of the app menu. Drives both the system tray menu and, when no tray
/// host is present, the native menu window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuEntry {
    pub id: &'static str,
    pub label: String,
    pub enabled: bool,
    pub checked: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiSnapshot {
    pub is_fully_ready: bool,
    pub model_ready: bool,
    pub model_status: Option<String>,
    pub model_progress: Option<u8>,
    pub model_error: Option<String>,
    pub model_error_detail: Option<String>,
    pub needs_paste_permission: bool,
    pub paste_ready: bool,
    pub hotkey_raw: String,
    pub hotkey_display: String,
    pub is_wayland: bool,
    pub is_hyprland: bool,
    pub is_flatpak: bool,
}

struct MutableState {
    config: Config,
    model: ModelState,
    update: Option<UpdateManifest>,
    update_status: Option<(String, bool)>,
    updating: bool,
    runtime_started: bool,
    cmds: Option<Sender<Cmd>>,
    restart_exe: Option<PathBuf>,
}

pub struct App {
    state: Mutex<MutableState>,
    model_dir: PathBuf,
    status_tx: Sender<Status>,
    windowed: bool,
    reconcile_queued: AtomicBool,
    x11_hotkey: OnceLock<X11Hotkey>,
    portal_hotkey: OnceLock<PortalHandle>,
    wayland_paster: OnceLock<WaylandPasteHandle>,
}

impl App {
    pub fn new(
        config: Config,
        model_dir: PathBuf,
        status_tx: Sender<Status>,
        windowed: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(MutableState {
                config,
                model: ModelState::default(),
                update: None,
                update_status: None,
                updating: false,
                runtime_started: false,
                cmds: None,
                restart_exe: None,
            }),
            model_dir,
            status_tx,
            windowed,
            reconcile_queued: AtomicBool::new(false),
            x11_hotkey: OnceLock::new(),
            portal_hotkey: OnceLock::new(),
            wayland_paster: OnceLock::new(),
        })
    }

    pub fn set_wayland_paster(&self, wp: WaylandPasteHandle) {
        let _ = self.wayland_paster.set(wp);
    }

    pub fn is_model_ready(&self) -> bool {
        self.state.lock().unwrap().model.ready
    }

    pub fn configured_hotkey(&self) -> String {
        self.state.lock().unwrap().config.hotkey.clone()
    }

    pub fn set_config_hotkey(&self, hotkey: &str) {
        let mut s = self.state.lock().unwrap();
        s.config.hotkey = hotkey.to_string();
        let _ = s.config.save();
    }

    pub fn send_audio_cmd(&self, cmd: Cmd) -> bool {
        let tx = self.state.lock().unwrap().cmds.clone();
        match tx {
            Some(tx) => tx.send(cmd).is_ok(),
            None => false,
        }
    }

    pub fn needs_paste_permission(&self) -> bool {
        self.wayland_paster
            .get()
            .map(|wp| wp.needs_permission())
            .unwrap_or(false)
    }

    pub fn paste_ready(&self) -> bool {
        self.wayland_paster
            .get()
            .map(|wp| wp.is_authorized())
            .unwrap_or(true)
    }

    pub fn request_paste_permission(&self) {
        if let Some(wp) = self.wayland_paster.get() {
            wp.authorize();
        }
    }

    pub fn configure_wayland_hotkey(&self) {
        if let Some(portal) = self.portal_hotkey.get() {
            portal.send(PortalMsg::Configure);
        }
    }

    pub fn current_hotkey_raw(&self) -> String {
        if let Some(bound) = hyprland::bound_key() {
            bound
        } else if let Some(portal) = self.portal_hotkey.get() {
            portal.display()
        } else {
            self.state.lock().unwrap().config.hotkey.clone()
        }
    }

    pub fn ui_snapshot(&self) -> UiSnapshot {
        let model = self.state.lock().unwrap().model.clone();
        let hotkey_raw = self.current_hotkey_raw();
        let hotkey_display = hotkey::format_display(&hotkey_raw);
        let needs_paste = self.needs_paste_permission();
        let paste_ok = self.paste_ready();
        UiSnapshot {
            is_fully_ready: model.ready && (!needs_paste || paste_ok),
            model_ready: model.ready,
            model_status: model.status_text,
            model_progress: model.progress,
            model_error: model.error_text,
            model_error_detail: model.error_detail,
            needs_paste_permission: needs_paste,
            paste_ready: paste_ok,
            hotkey_raw,
            hotkey_display,
            is_wayland: portal::session_is_wayland(),
            is_hyprland: hyprland::is_hyprland(),
            is_flatpak: portal::is_flatpak(),
        }
    }

    pub fn menu_entries(&self) -> Vec<MenuEntry> {
        let (model, update_status, cfg_start_at_login) = {
            let s = self.state.lock().unwrap();
            (
                s.model.clone(),
                s.update_status.clone(),
                s.config.start_at_login,
            )
        };
        let start_at_login = hyprland::autostart_enabled().unwrap_or(cfg_start_at_login);
        let fully_ready = model.ready && (!self.needs_paste_permission() || self.paste_ready());
        let hotkey_display = hotkey::format_display(&self.current_hotkey_raw());
        build_menu_entries(
            env!("CARGO_PKG_VERSION"),
            &model,
            update_status.as_ref(),
            fully_ready,
            &hotkey_display,
            start_at_login,
        )
    }

    /// Schedule a coalesced refresh of the tray menu and any open GTK windows
    /// on the GTK main thread.
    pub fn reconcile(self: &Arc<Self>) {
        if self.reconcile_queued.swap(true, Ordering::AcqRel) {
            return;
        }
        let app = self.clone();
        glib::MainContext::default().invoke(move || {
            app.reconcile_queued.store(false, Ordering::Release);
            let entries = app.menu_entries();
            let snapshot = app.ui_snapshot();
            crate::tray::sync_menu(&entries);
            crate::ui::sync(&app, &snapshot, &entries);
        });
    }

    pub fn on_second_launch(self: &Arc<Self>) {
        let app = self.clone();
        glib::MainContext::default().invoke(move || {
            if app.windowed {
                crate::ui::show_menu(&app);
            } else if !app.ui_snapshot().is_fully_ready {
                crate::ui::show_settings(&app);
            } else if let Some(portal) = app.portal_hotkey.get() {
                portal.send(PortalMsg::Configure);
            } else {
                crate::ui::show_settings(&app);
            }
        });
    }

    pub fn handle_menu_action(self: &Arc<Self>, id: &str) {
        match id {
            "update" => updater::start_install(self.clone()),
            "hotkey" => {
                let portal = self
                    .portal_hotkey
                    .get()
                    .filter(|_| !hyprland::is_hyprland());
                match portal {
                    Some(portal) if self.ui_snapshot().is_fully_ready => {
                        portal.send(PortalMsg::Configure);
                    }
                    _ => crate::ui::show_settings(self),
                }
            }
            "start_at_login" => self.toggle_start_at_login(),
            "quit" => self.quit(),
            _ => {}
        }
    }

    pub fn quit(&self) {
        self.send_audio_cmd(Cmd::Cancel);
        glib::MainContext::default().invoke(|| {
            gtk::main_quit();
        });
    }

    pub fn request_restart(&self, exe: PathBuf) {
        self.state.lock().unwrap().restart_exe = Some(exe);
        self.quit();
    }

    pub fn take_restart_exe(&self) -> Option<PathBuf> {
        self.state.lock().unwrap().restart_exe.take()
    }

    // ---- Model setup -------------------------------------------------------

    pub fn start_model_setup(self: &Arc<Self>) {
        if model::model_ready(&self.model_dir) {
            self.load_model_and_finish_setup();
        } else {
            self.start_model_download();
        }
    }

    pub fn start_model_download(self: &Arc<Self>) {
        let model_dir = {
            let mut s = self.state.lock().unwrap();
            if s.model.in_flight || s.model.ready {
                return;
            }
            s.model = ModelState {
                ready: false,
                in_flight: true,
                status_text: Some("Downloading speech model…".into()),
                progress: None,
                error_text: None,
                error_detail: None,
            };
            let _ = self.status_tx.send(Status::Downloading);
            self.model_dir.clone()
        };
        self.reconcile();

        let app = self.clone();
        std::thread::Builder::new()
            .name("model-download".into())
            .spawn(move || {
                let app_prog = app.clone();
                let app_stage = app.clone();
                let outcome = model::download_and_extract(
                    &model_dir,
                    move |pct| {
                        {
                            let mut s = app_prog.state.lock().unwrap();
                            s.model.progress = Some(pct);
                            s.model.status_text = Some(format!("Downloading speech model… {pct}%"));
                        }
                        app_prog.reconcile();
                    },
                    move |stage| {
                        {
                            let mut s = app_stage.state.lock().unwrap();
                            s.model.progress = None;
                            s.model.status_text = Some(stage.to_string());
                        }
                        app_stage.reconcile();
                    },
                );

                match outcome {
                    Ok(()) => {
                        app.state.lock().unwrap().model.in_flight = false;
                        app.load_model_and_finish_setup();
                    }
                    Err(e) => {
                        eprintln!("model download failed: {e:#}");
                        let short = model::short_error(&e);
                        let detail = format!("{e:#}");
                        {
                            let mut s = app.state.lock().unwrap();
                            s.model = ModelState {
                                ready: false,
                                in_flight: false,
                                status_text: None,
                                progress: None,
                                error_text: Some(short),
                                error_detail: Some(detail),
                            };
                            let _ = app.status_tx.send(Status::Idle);
                        }
                        app.reconcile();
                    }
                }
            })
            .expect("failed to spawn model download thread");
    }

    pub fn load_model_and_finish_setup(self: &Arc<Self>) {
        let (model_dir, num_threads, status_tx, wayland_paster) = {
            let mut s = self.state.lock().unwrap();
            if s.model.in_flight || s.model.ready {
                return;
            }
            s.model = ModelState {
                ready: false,
                in_flight: true,
                status_text: Some("Loading speech model…".into()),
                progress: None,
                error_text: None,
                error_detail: None,
            };
            (
                self.model_dir.clone(),
                s.config.num_threads,
                self.status_tx.clone(),
                self.wayland_paster.get().cloned(),
            )
        };
        self.reconcile();

        let app = self.clone();
        std::thread::Builder::new()
            .name("model-load".into())
            .spawn(move || {
                match asr::spawn(model_dir, num_threads, status_tx.clone(), wayland_paster) {
                    Ok(asr_tx) => {
                        let cmds = audio::spawn_actor(asr_tx, status_tx.clone());
                        {
                            let mut s = app.state.lock().unwrap();
                            s.cmds = Some(cmds);
                            s.model = ModelState {
                                ready: true,
                                in_flight: false,
                                status_text: None,
                                progress: None,
                                error_text: None,
                                error_detail: None,
                            };
                        }
                        let _ = status_tx.send(Status::Idle);
                        app.finish_runtime_setup();
                        app.reconcile();
                    }
                    Err(e) => {
                        eprintln!("model load failed: {e:#}");
                        {
                            let mut s = app.state.lock().unwrap();
                            s.model = ModelState {
                                ready: false,
                                in_flight: false,
                                status_text: None,
                                progress: None,
                                error_text: Some("Model failed to load".into()),
                                error_detail: Some(format!("{e:#}")),
                            };
                        }
                        let _ = status_tx.send(Status::Idle);
                        app.reconcile();
                        let app_ui = app.clone();
                        glib::MainContext::default().invoke(move || {
                            crate::ui::show_settings(&app_ui);
                        });
                    }
                }
            })
            .expect("failed to spawn model loader thread");
    }

    fn finish_runtime_setup(self: &Arc<Self>) {
        let hotkey = {
            let mut s = self.state.lock().unwrap();
            if s.runtime_started {
                return;
            }
            s.runtime_started = true;
            s.config.hotkey.clone()
        };

        if hyprland::is_hyprland() {
            // Hyprland uses config binds + CLI socket; GlobalShortcuts portal
            // ConfigureShortcuts is a no-op there.
        } else if portal::session_is_wayland() {
            let handle = crate::hotkey::portal::spawn(self.clone(), hotkey);
            let _ = self.portal_hotkey.set(handle);
        } else if let Some(x11) = X11Hotkey::init(self.clone(), &hotkey) {
            let _ = self.x11_hotkey.set(x11);
        }

        updater::spawn_checks(self.clone());
    }

    // ---- Hotkey capture & persistence --------------------------------------

    pub fn begin_hotkey_capture(&self) -> Result<(), String> {
        if !self.is_model_ready() {
            return Err("Speech model is not ready yet".into());
        }
        if let Some(portal) = self.portal_hotkey.get() {
            portal.send(PortalMsg::Configure);
            return Ok(());
        }
        if let Some(x11) = self.x11_hotkey.get() {
            x11.begin_capture();
        }
        Ok(())
    }

    pub fn cancel_hotkey_capture(&self) {
        if !self.is_model_ready() {
            return;
        }
        if let Some(x11) = self.x11_hotkey.get() {
            let configured = self.configured_hotkey();
            let _ = x11.cancel_capture(&configured);
        }
    }

    pub fn set_hotkey(self: &Arc<Self>, new_hotkey: &str) -> Result<(), String> {
        if !self.is_model_ready() {
            return Err("Speech model is not ready yet".into());
        }
        if hyprland::is_hyprland() {
            let spec = hotkey::to_hyprland_spec(new_hotkey);
            hyprland::apply_bind(&spec)?;
            self.reconcile();
            return Ok(());
        }
        if let Some(portal) = self.portal_hotkey.get() {
            portal.send(PortalMsg::Configure);
            return Ok(());
        }
        let Some(x11) = self.x11_hotkey.get() else {
            return Err("Hotkey manager is not active".into());
        };
        let old_hotkey = self.configured_hotkey();
        x11.set_hotkey(&old_hotkey, new_hotkey)?;

        let save = {
            let mut s = self.state.lock().unwrap();
            s.config.hotkey = new_hotkey.to_string();
            let res = s.config.save();
            if res.is_err() {
                s.config.hotkey = old_hotkey.clone();
            }
            res
        };
        if let Err(e) = save {
            let _ = x11.set_hotkey(new_hotkey, &old_hotkey);
            return Err(e.to_string());
        }
        self.reconcile();
        Ok(())
    }

    // ---- Start at login ----------------------------------------------------

    fn toggle_start_at_login(self: &Arc<Self>) {
        let current = hyprland::autostart_enabled()
            .unwrap_or_else(|| self.state.lock().unwrap().config.start_at_login);
        if let Err(e) = self.apply_start_at_login(!current) {
            eprintln!("failed to update start at login: {e}");
        }
        self.reconcile();
    }

    fn apply_start_at_login(&self, enabled: bool) -> Result<(), String> {
        if hyprland::autostart_enabled().is_some() {
            hyprland::set_autostart(enabled)?;
        }
        if portal::is_flatpak() {
            portal::request_background_autostart(enabled).map_err(|e| format!("{e:#}"))?;
        } else {
            let dir = dirs::config_dir()
                .ok_or("cannot find config directory")?
                .join("autostart");
            let path = dir.join("talkist.desktop");
            if enabled {
                if path.exists() {
                    std::fs::remove_file(&path).map_err(|e| e.to_string())?;
                }
            } else {
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                std::fs::write(&path, "[Desktop Entry]\nHidden=true\n")
                    .map_err(|e| e.to_string())?;
            }
        }
        let mut s = self.state.lock().unwrap();
        s.config.start_at_login = enabled;
        s.config.save().map_err(|e| e.to_string())
    }

    // ---- Updater state -----------------------------------------------------

    pub fn set_update_available(self: &Arc<Self>, manifest: UpdateManifest) {
        {
            let mut s = self.state.lock().unwrap();
            let version = manifest.version.clone();
            s.update = Some(manifest);
            if !s.updating {
                s.update_status = Some((format!("Update to {version}"), true));
            }
        }
        self.reconcile();
    }

    pub fn begin_update_install(self: &Arc<Self>) -> Option<UpdateManifest> {
        let manifest = {
            let mut s = self.state.lock().unwrap();
            if s.updating {
                return None;
            }
            let manifest = s.update.clone()?;
            s.updating = true;
            s.update_status = Some(("Downloading 0%".into(), false));
            manifest
        };
        self.reconcile();
        Some(manifest)
    }

    pub fn set_update_status(self: &Arc<Self>, text: String, enabled: bool) {
        self.state.lock().unwrap().update_status = Some((text, enabled));
        self.reconcile();
    }

    pub fn fail_update_install(self: &Arc<Self>, version: &str) {
        {
            let mut s = self.state.lock().unwrap();
            s.updating = false;
            s.update_status = Some((format!("Update to {version} (retry)"), true));
        }
        self.reconcile();
    }
}

/// Pure menu-row builder so menu logic can be unit-tested without GTK.
pub fn build_menu_entries(
    version: &str,
    model: &ModelState,
    update_status: Option<&(String, bool)>,
    fully_ready: bool,
    hotkey_display: &str,
    start_at_login: bool,
) -> Vec<MenuEntry> {
    let entry = |id, label: String, enabled| MenuEntry {
        id,
        label,
        enabled,
        checked: None,
    };

    let status = model
        .status_text
        .clone()
        .or_else(|| {
            model
                .error_text
                .as_ref()
                .map(|err| format!("Setup error: {err}"))
        })
        .or_else(|| (!model.ready).then(|| "Loading speech model…".to_string()));

    let hotkey_label = if !fully_ready {
        "Finish Setup…".to_string()
    } else {
        format!("Hotkey: {hotkey_display}")
    };

    let mut entries = vec![entry("version", format!("Talkist {version}"), false)];
    if let Some(text) = status {
        entries.push(entry("status", text, false));
    }
    if let Some((text, enabled)) = update_status {
        entries.push(entry("update", text.clone(), *enabled));
    }
    entries.push(entry("separator", String::new(), false));
    entries.push(entry("hotkey", hotkey_label, true));
    entries.push(MenuEntry {
        id: "start_at_login",
        label: "Start at login".into(),
        enabled: true,
        checked: Some(start_at_login),
    });
    entries.push(entry("quit", "Quit".into(), true));
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_shows_setup_progress_and_finish_setup() {
        let model = ModelState {
            ready: false,
            in_flight: true,
            status_text: Some("Downloading speech model… 42%".into()),
            progress: Some(42),
            error_text: None,
            error_detail: None,
        };
        let entries = build_menu_entries("1.0.0", &model, None, false, "F9", true);
        let ids: Vec<&str> = entries.iter().map(|e| e.id).collect();
        assert_eq!(
            ids,
            vec!["version", "status", "separator", "hotkey", "start_at_login", "quit"]
        );
        assert_eq!(entries[1].label, "Downloading speech model… 42%");
        assert_eq!(entries[3].label, "Finish Setup…");
        assert_eq!(entries[4].checked, Some(true));
    }

    #[test]
    fn menu_shows_hotkey_and_optional_update_when_ready() {
        let model = ModelState {
            ready: true,
            ..Default::default()
        };
        let update = ("Update to 1.1.0".to_string(), true);
        let entries = build_menu_entries("1.0.0", &model, Some(&update), true, "Caps Lock", false);
        let ids: Vec<&str> = entries.iter().map(|e| e.id).collect();
        assert_eq!(
            ids,
            vec!["version", "update", "separator", "hotkey", "start_at_login", "quit"]
        );
        assert_eq!(entries[1].label, "Update to 1.1.0");
        assert!(entries[1].enabled);
        assert_eq!(entries[3].label, "Hotkey: Caps Lock");
        assert_eq!(entries[4].checked, Some(false));
    }
}
