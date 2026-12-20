// Command-line control and single-instance IPC over `$XDG_RUNTIME_DIR/talkist.sock`.
//
// Handled before GTK initialisation so compositor keybinds (`talkist toggle` /
// `talkist stop`) cost a few milliseconds rather than a full UI startup.
use crate::audio::Cmd;
use crate::state::App;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

static BOUND_SOCKET: OnceLock<PathBuf> = OnceLock::new();

const USAGE: &str = "\
Usage: talkist [COMMAND]

With no command, launches Talkist (or shows it if it is already running).

Commands:
  start         Start recording
  stop          Stop recording and insert the transcript
  toggle        Start or stop recording
  bind [KEY]    Hyprland: hold KEY to talk (e.g. F9, SUPER+/, Control_R).
                With no KEY, show the current binding.
  unbind        Hyprland: remove the binding
  help          Show this help

Other compositors: bind key press to `talkist toggle` and key release to
`talkist stop`. Sway example:
  bindsym --no-repeat F9 exec talkist toggle
  bindsym --release F9 exec talkist stop";

/// Handle command-line arguments. Returns `Some(exit_code)` when the process
/// should exit instead of launching the app.
pub fn run_from_args() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let first = args.first()?;
    let code = match first.as_str() {
        "start" | "stop" | "toggle" => send(first),
        "bind" => crate::hotkey::hyprland::cli_bind(args.get(1).map(String::as_str)),
        "unbind" => crate::hotkey::hyprland::cli_unbind(),
        #[cfg(debug_assertions)]
        "__type" => match crate::paste::wlroots::insert_text(&args[1..].join(" ")) {
            Ok(m) => {
                eprintln!("{m:?}");
                0
            }
            Err(e) => {
                eprintln!("{e:#}");
                1
            }
        },
        "help" | "-h" | "--help" => {
            println!("{USAGE}");
            0
        }
        "-V" | "--version" => {
            println!("talkist {}", env!("CARGO_PKG_VERSION"));
            0
        }
        other => {
            eprintln!("talkist: unknown command {other:?}\n\n{USAGE}");
            2
        }
    };
    Some(code)
}

fn socket_path() -> Option<PathBuf> {
    let mut dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    if crate::portal::is_flatpak() {
        dir = dir.join("app").join(crate::portal::APP_ID);
    }
    Some(dir.join("talkist.sock"))
}

/// If another Talkist instance is already listening on our runtime socket, ask
/// it to present itself and return `true` so this launch exits immediately.
pub fn focus_existing_instance() -> bool {
    let Some(path) = socket_path() else {
        return false;
    };
    let Ok(mut stream) = UnixStream::connect(path) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    if writeln!(stream, "show").is_err() {
        return false;
    }
    let mut reply = String::new();
    let _ = BufReader::new(stream).read_line(&mut reply);
    reply.trim() == "ok"
}

/// Tell a running Talkist to re-read its state, if one is running.
pub fn refresh_running_app() {
    let Some(path) = socket_path() else { return };
    if let Ok(mut stream) = UnixStream::connect(path) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
        if writeln!(stream, "refresh").is_ok() {
            let _ = BufReader::new(stream).read_line(&mut String::new());
        }
    }
}

fn send(cmd: &str) -> i32 {
    let Some(path) = socket_path() else {
        eprintln!("talkist: XDG_RUNTIME_DIR is not set");
        return 1;
    };
    let mut stream = match UnixStream::connect(&path) {
        Ok(s) => s,
        Err(_) => {
            eprintln!("talkist: Talkist is not running");
            return 1;
        }
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    if writeln!(stream, "{cmd}").is_err() {
        eprintln!("talkist: lost connection to Talkist");
        return 1;
    }
    let mut reply = String::new();
    let _ = BufReader::new(stream).read_line(&mut reply);
    match reply.trim() {
        "ok" => 0,
        "" => {
            eprintln!("talkist: no reply from Talkist");
            1
        }
        msg => {
            eprintln!("talkist: {msg}");
            1
        }
    }
}

/// Listen for CLI commands and second-launch focus requests.
pub fn serve(app: Arc<App>) {
    let Some(path) = socket_path() else {
        eprintln!("XDG_RUNTIME_DIR unset; command-line control disabled");
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("cannot listen on {}: {e}", path.display());
            return;
        }
    };
    let _ = BOUND_SOCKET.set(path);
    std::thread::Builder::new()
        .name("cli-socket".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut line = String::new();
                if BufReader::new(&stream).read_line(&mut line).is_err() {
                    continue;
                }
                let reply = handle(&app, line.trim());
                let mut stream = stream;
                let _ = writeln!(stream, "{reply}");
            }
        })
        .expect("failed to spawn cli socket thread");
}

/// Remove the runtime socket bound by this process before exiting or
/// `exec`-relaunching, so a replacement instance does not mistake us for an
/// already-running copy.
pub fn remove_socket() {
    if let Some(path) = BOUND_SOCKET.get() {
        let _ = std::fs::remove_file(path);
    }
}

fn handle(app: &Arc<App>, cmd: &str) -> String {
    match cmd {
        "show" => {
            app.on_second_launch();
            return "ok".into();
        }
        "refresh" => {
            app.reconcile();
            return "ok".into();
        }
        _ => {}
    }
    let cmd = match cmd {
        "start" => Cmd::Start,
        "stop" => Cmd::StopSend,
        "toggle" => Cmd::Toggle,
        other => return format!("unknown command {other:?}"),
    };
    if !app.is_model_ready() {
        return "Talkist is still setting up (model not loaded yet)".into();
    }
    if app.send_audio_cmd(cmd) {
        "ok".into()
    } else {
        "recorder is not running".into()
    }
}
