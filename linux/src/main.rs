// Talkist — local-only push-to-talk dictation for Linux.
mod asr;
mod audio;
mod cli;
mod config;
mod hotkey;
mod model;
mod paste;
mod portal;
mod state;
mod tray;
mod ui;
mod updater;

use audio::{Cmd, Status};
use config::Config;
use state::App;

fn main() {
    if let Some(code) = cli::run_from_args() {
        std::process::exit(code);
    }

    // Single-instance check via our runtime Unix socket before initializing GTK.
    if cli::focus_existing_instance() {
        return;
    }

    let config = Config::load();
    let model_dir = config::model_dir().unwrap_or_else(|| {
        eprintln!("cannot determine model directory (no XDG data dir?)");
        std::process::exit(1);
    });

    tray::ensure_tray_support();
    let windowed = !tray::watcher_present();

    gtk::init().expect("failed to initialize GTK");

    let (status_tx, status_rx) = std::sync::mpsc::channel();
    let files_ready = model::model_ready(&model_dir);
    let app = App::new(config, model_dir, status_tx, windowed);

    cli::serve(app.clone());

    if portal::session_is_wayland() {
        let app_for_paste = app.clone();
        let wp = paste::WaylandPasteHandle::spawn(move || app_for_paste.reconcile());
        app.set_wayland_paster(wp);
    }

    tray::init(app.clone(), files_ready);
    tray::spawn_status_loop(
        status_rx,
        if files_ready {
            Status::Idle
        } else {
            Status::Downloading
        },
    );

    // Cancel any active recording if the machine suspends.
    let app_for_sleep = app.clone();
    portal::spawn_sleep_watcher(move || {
        app_for_sleep.send_audio_cmd(Cmd::Cancel);
    });

    let needs_paste = app.needs_paste_permission() && !app.paste_ready();
    app.start_model_setup();

    if !files_ready || needs_paste {
        ui::show_settings(&app);
    }
    if windowed {
        ui::show_menu(&app);
    }

    gtk::main();

    tray::shutdown();
    cli::remove_socket();

    if let Some(exe) = app.take_restart_exe() {
        use std::os::unix::process::CommandExt;
        let err = std::process::Command::new(&exe).exec();
        eprintln!("failed to relaunch {}: {err}", exe.display());
        std::process::exit(1);
    }
}
