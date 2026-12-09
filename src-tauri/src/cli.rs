// Command-line control of a running Talkist, for compositors where the app
// cannot own a global hotkey (Hyprland, Sway, Niri, ...): the compositor runs
// `talkist toggle` on key press and `talkist stop` on release.
// (toggle, not start: Hyprland drops the release when the modifier is let
// go first, so a second press must be able to end a stuck recording)
//
// Commands reach the running instance over a Unix socket in the runtime dir,
// before any GTK/Tauri initialisation, so a key press costs a few ms rather
// than a second app launch.

use crate::audio::Cmd;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::Duration;
use tauri::{AppHandle, Manager};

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
        "bind" => bind(args.get(1).map(String::as_str)),
        "unbind" => unbind(),
        #[cfg(debug_assertions)]
        "__type" => match crate::wlr_input::insert_text(&args[1..].join(" ")) {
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
        // Shared between all sandbox instances of this app.
        dir = dir.join("app").join("com.talkist.app");
    }
    Some(dir.join("talkist.sock"))
}

/// Tell a running Talkist to re-read its state, if one is running.
fn refresh_running_app() {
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

/// Listen for CLI commands in the running instance.
pub fn serve(app: AppHandle) {
    let Some(path) = socket_path() else {
        eprintln!("XDG_RUNTIME_DIR unset; command-line control disabled");
        return;
    };
    // Only one instance gets this far (single-instance plugin), so any
    // existing socket file is stale.
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("cannot listen on {}: {e}", path.display());
            return;
        }
    };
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
        .expect("failed to spawn the cli socket thread");
}

fn handle(app: &AppHandle, cmd: &str) -> String {
    if cmd == "refresh" {
        // `talkist bind` changed the Hyprland file; show the new key.
        crate::sync_tray_menu(app);
        crate::emit_app_state(app);
        return "ok".into();
    }
    let cmd = match cmd {
        "start" => Cmd::Start,
        "stop" => Cmd::StopSend,
        "toggle" => Cmd::Toggle,
        other => return format!("unknown command {other:?}"),
    };
    let state = app.state::<crate::AppState>();
    let Some(tx) = state.cmds.lock().unwrap().clone() else {
        return "Talkist is still setting up (model not loaded yet)".into();
    };
    match tx.send(cmd) {
        Ok(()) => "ok".into(),
        Err(_) => "recorder is not running".into(),
    }
}

// ---- Hyprland key binding ------------------------------------------------
//
// Hyprland 0.5x+ reads only ~/.config/hypr/hyprland.lua; older releases read
// hyprland.conf (hyprlang). We write our binds to a separate talkist.lua /
// talkist.conf and pull it in from the main config with one line, so the
// user's own file is touched at most once.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Syntax {
    Lua,
    Conf,
}

impl Syntax {
    fn file_name(self) -> &'static str {
        match self {
            Syntax::Lua => "talkist.lua",
            Syntax::Conf => "talkist.conf",
        }
    }

    fn main_file(self) -> &'static str {
        match self {
            Syntax::Lua => "hyprland.lua",
            Syntax::Conf => "hyprland.conf",
        }
    }

    fn header(self) -> &'static str {
        match self {
            Syntax::Lua => "-- Managed by Talkist (`talkist bind <key>`, Start at login).\n",
            Syntax::Conf => "# Managed by Talkist (`talkist bind <key>`, Start at login).\n",
        }
    }

    fn include_line(self, ours: &std::path::Path) -> String {
        match self {
            Syntax::Lua => "require(\"talkist\")".into(),
            Syntax::Conf => format!("source = {}", ours.display()),
        }
    }

    fn is_include_line(self, line: &str) -> bool {
        let l = line.trim();
        match self {
            Syntax::Lua => l.starts_with("require") && l.contains("\"talkist\""),
            Syntax::Conf => l.starts_with("source") && l.contains("talkist.conf"),
        }
    }

    fn autostart_line(self, exe: &str) -> String {
        match self {
            Syntax::Lua => format!(
                "hl.on(\"hyprland.start\", function() hl.exec_cmd(\"{exe}\") end)\n"
            ),
            Syntax::Conf => format!("exec-once = {exe}\n"),
        }
    }

    fn is_autostart_line(self, line: &str) -> bool {
        let l = line.trim_start();
        match self {
            Syntax::Lua => l.starts_with("hl.on(\"hyprland.start\""),
            Syntax::Conf => l.starts_with("exec-once"),
        }
    }

    fn comment(self) -> &'static str {
        match self {
            Syntax::Lua => "--",
            Syntax::Conf => "#",
        }
    }
}

pub(crate) fn is_hyprland() -> bool {
    std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
}

fn hypr_dir() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("hypr"))
}

/// Which config language this Hyprland reads: whichever main file exists.
fn detect_syntax(dir: &std::path::Path) -> Option<Syntax> {
    [Syntax::Lua, Syntax::Conf]
        .into_iter()
        .find(|s| dir.join(s.main_file()).exists())
}

struct KeySpec {
    mods: Vec<&'static str>,
    key: String,
}

impl KeySpec {
    fn display(&self) -> String {
        let mut parts: Vec<&str> = self.mods.clone();
        parts.push(&self.key);
        parts.join("+")
    }
}

/// Parse "SUPER+SHIFT+/" into modifiers and an xkb keysym name ("slash").
fn parse_key_spec(spec: &str) -> Result<KeySpec, String> {
    let spec = spec.trim();
    let (mods, key) = if spec == "+" {
        ("", "+")
    } else if let Some(m) = spec.strip_suffix("++") {
        (m, "+")
    } else {
        match spec.rsplit_once('+') {
            Some((m, k)) => (m, k.trim()),
            None => ("", spec),
        }
    };
    if key.is_empty() {
        return Err(format!("no key in {spec:?}"));
    }
    let mut out = Vec::new();
    for m in mods.split('+').map(str::trim).filter(|m| !m.is_empty()) {
        let name = match m.to_ascii_uppercase().as_str() {
            "SUPER" | "WIN" | "META" | "MOD4" | "LOGO" | "CMD" => "SUPER",
            "SHIFT" => "SHIFT",
            "CTRL" | "CONTROL" => "CTRL",
            "ALT" | "MOD1" => "ALT",
            _ => return Err(format!("unknown modifier {m:?} (use SUPER, SHIFT, CTRL, ALT)")),
        };
        if !out.contains(&name) {
            out.push(name);
        }
    }
    Ok(KeySpec {
        mods: out,
        key: keysym_for(key),
    })
}

fn keysym_for(key: &str) -> String {
    let mut chars = key.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        // Already a keysym name: F9, Control_R, XF86Launch1, space, ...
        return key.to_string();
    };
    if c.is_ascii_alphanumeric() {
        return c.to_ascii_lowercase().to_string();
    }
    match PUNCT_KEYSYMS.iter().find(|(p, _)| *p == c) {
        Some((_, name)) => name.to_string(),
        None => key.to_string(),
    }
}

const PUNCT_KEYSYMS: &[(char, &str)] = &[
    ('/', "slash"),
    ('\\', "backslash"),
    ('.', "period"),
    (',', "comma"),
    (';', "semicolon"),
    ('\'', "apostrophe"),
    ('`', "grave"),
    ('-', "minus"),
    ('=', "equal"),
    ('+', "plus"),
    ('[', "bracketleft"),
    (']', "bracketright"),
    (' ', "space"),
];

/// "SUPER + backslash" (as written in our Hyprland file) to "Super+\\".
fn bind_label(spec: &str) -> String {
    spec.split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|part| match part {
            "SUPER" => "Super".to_string(),
            "CTRL" | "CONTROL" => "Ctrl".to_string(),
            "ALT" => "Alt".to_string(),
            "SHIFT" => "Shift".to_string(),
            k if k.len() == 1 => k.to_ascii_uppercase(),
            k => match PUNCT_KEYSYMS.iter().find(|(_, name)| *name == k) {
                Some((' ', _)) => "Space".to_string(),
                Some((c, _)) => c.to_string(),
                None => k.to_string(),
            },
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// True for keys that type a character, which stop typing while bound.
fn types_text(k: &KeySpec) -> bool {
    k.mods.is_empty()
        && (k.key.chars().count() == 1
            || matches!(
                k.key.as_str(),
                "slash" | "backslash" | "period" | "comma" | "semicolon" | "apostrophe"
                    | "grave" | "minus" | "equal" | "plus" | "bracketleft" | "bracketright"
                    | "space"
            ))
}

fn exec_command() -> String {
    if crate::portal::is_flatpak() {
        return "flatpak run com.talkist.app".into();
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.canonicalize().ok())
        .map(|p| p.display().to_string())
        .filter(|p| !p.contains([' ', '"', '\\', '\'']))
        .unwrap_or_else(|| "talkist".into())
}

fn binding_lines(syntax: Syntax, k: &KeySpec, exe: &str) -> String {
    match syntax {
        Syntax::Lua => {
            let mut parts: Vec<&str> = k.mods.clone();
            parts.push(&k.key);
            let keys = parts.join(" + ");
            format!(
                "hl.bind(\"{keys}\", hl.dsp.exec_cmd(\"{exe} toggle\"))\n\
                 hl.bind(\"{keys}\", hl.dsp.exec_cmd(\"{exe} stop\"), {{ release = true }})\n"
            )
        }
        Syntax::Conf => {
            let mods = k.mods.join(" ");
            let key = &k.key;
            format!(
                "bind = {mods}, {key}, exec, {exe} toggle\n\
                 bindr = {mods}, {key}, exec, {exe} stop\n"
            )
        }
    }
}

fn sway_lines(k: &KeySpec, exe: &str) -> String {
    let mut parts: Vec<String> = k
        .mods
        .iter()
        .map(|m| match *m {
            "SUPER" => "Mod4".to_string(),
            "ALT" => "Mod1".to_string(),
            "CTRL" => "Ctrl".to_string(),
            other => other.to_lowercase(),
        })
        .collect();
    parts.push(k.key.clone());
    let keys = parts.join("+");
    format!(
        "bindsym --no-repeat {keys} exec {exe} toggle\n\
         bindsym --release {keys} exec {exe} stop\n"
    )
}

fn bind(spec: Option<&str>) -> i32 {
    let Some(spec) = spec else {
        show_binding();
        return 0;
    };
    let k = match parse_key_spec(spec) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("talkist: {e}");
            return 2;
        }
    };
    let exe = exec_command();

    if !is_hyprland() {
        eprintln!("talkist bind configures Hyprland only. For Sway, add:\n");
        println!("{}", sway_lines(&k, &exe));
        eprintln!("Other compositors: run `talkist toggle` on key press and `talkist stop` on release.");
        return 1;
    }
    let Some(dir) = hypr_dir() else {
        eprintln!("talkist: cannot find the config directory");
        return 1;
    };
    let Some(syntax) = detect_syntax(&dir) else {
        eprintln!(
            "talkist: no hyprland.lua or hyprland.conf in {}. Add this to your Hyprland config:\n",
            dir.display()
        );
        println!("{}", binding_lines(Syntax::Lua, &k, &exe));
        return 1;
    };
    let lines = binding_lines(syntax, &k, &exe);
    if crate::portal::is_flatpak() {
        // The sandbox can neither write ~/.config/hypr nor run hyprctl.
        println!("Add this to {}:\n\n{lines}", dir.join(syntax.main_file()).display());
        return 0;
    }

    let ours = dir.join(syntax.file_name());
    let autostart = read_ours(syntax, &ours).1;
    if let Err(e) = write_ours(syntax, &ours, &lines, autostart) {
        eprintln!("talkist: {e}");
        return 1;
    }
    if let Err(e) = ensure_included(syntax, &dir.join(syntax.main_file()), &ours) {
        eprintln!("talkist: {e}");
        eprintln!(
            "Add this line to {} yourself:\n\n  {}",
            dir.join(syntax.main_file()).display(),
            syntax.include_line(&ours)
        );
        return 1;
    }
    reload_hyprland();
    refresh_running_app();
    println!("Bound {}: hold it to talk, release to insert the text.", k.display());
    if types_text(&k) {
        println!("Note: {} no longer types in other apps while it is bound.", k.key);
    }
    0
}

fn show_binding() {
    let current = hypr_dir().and_then(|dir| {
        let syntax = detect_syntax(&dir)?;
        let path = dir.join(syntax.file_name());
        let text = std::fs::read_to_string(&path).ok()?;
        let body: Vec<String> = text
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with(syntax.comment()))
            .map(|l| format!("  {l}"))
            .collect();
        (!body.is_empty()).then(|| format!("Current binding ({}):\n{}", path.display(), body.join("\n")))
    });
    println!("{}", current.unwrap_or_else(|| "No key is bound.".into()));
    println!("\nUsage: talkist bind KEY   e.g. F9, SUPER+/, Control_R");
    println!("A key bound without modifiers stops typing in other apps.");
}

fn unbind() -> i32 {
    if !is_hyprland() {
        eprintln!("talkist unbind manages Hyprland bindings only.");
        return 1;
    }
    let Some(dir) = hypr_dir() else {
        return 1;
    };
    for syntax in [Syntax::Lua, Syntax::Conf] {
        let ours = dir.join(syntax.file_name());
        if ours.exists() {
            // Keep the file so the include line in the main config stays valid.
            let autostart = read_ours(syntax, &ours).1;
            if let Err(e) = write_ours(syntax, &ours, "", autostart) {
                eprintln!("talkist: {e}");
                return 1;
            }
        }
    }
    reload_hyprland();
    refresh_running_app();
    println!("Talkist key binding removed.");
    0
}

/// Our file's bind lines and whether it starts Talkist with Hyprland.
fn read_ours(syntax: Syntax, ours: &std::path::Path) -> (String, bool) {
    let text = std::fs::read_to_string(ours).unwrap_or_default();
    let mut binds = String::new();
    let mut autostart = false;
    for line in text.lines() {
        if line.trim().is_empty() || line.trim_start().starts_with(syntax.comment()) {
            continue;
        }
        if syntax.is_autostart_line(line) {
            autostart = true;
        } else {
            binds.push_str(line);
            binds.push('\n');
        }
    }
    (binds, autostart)
}

fn write_ours(
    syntax: Syntax,
    ours: &std::path::Path,
    binds: &str,
    autostart: bool,
) -> Result<(), String> {
    let mut text = syntax.header().to_string();
    text.push_str(binds);
    if autostart {
        text.push_str(&syntax.autostart_line(&exec_command()));
    }
    std::fs::write(ours, text).map_err(|e| format!("cannot write {}: {e}", ours.display()))
}

/// Whether Hyprland starts Talkist at login, or None when not on Hyprland
/// (or in Flatpak, which cannot see the Hyprland config).
pub fn hypr_autostart_enabled() -> Option<bool> {
    if !is_hyprland() || crate::portal::is_flatpak() {
        return None;
    }
    let dir = hypr_dir()?;
    let Some(syntax) = detect_syntax(&dir) else {
        return Some(false);
    };
    Some(read_ours(syntax, &dir.join(syntax.file_name())).1)
}

/// The key bound in our Hyprland file, for display ("Not set" when none), or
/// None when Hyprland is not in charge of the hotkey.
pub fn hypr_bound_key() -> Option<String> {
    if !is_hyprland() || crate::portal::is_flatpak() {
        return None;
    }
    let found = (|| {
        let dir = hypr_dir()?;
        let syntax = detect_syntax(&dir)?;
        let (binds, _) = read_ours(syntax, &dir.join(syntax.file_name()));
        let first = binds.lines().next()?;
        let spec = match syntax {
            Syntax::Lua => first.split('"').nth(1)?.to_string(),
            Syntax::Conf => {
                let mut fields = first.split_once('=')?.1.split(',');
                let mods = fields.next()?.split_whitespace().collect::<Vec<_>>().join("+");
                format!("{mods}+{}", fields.next()?.trim())
            }
        };
        Some(bind_label(&spec))
    })();
    Some(found.unwrap_or_else(|| "Not set".into()))
}

/// Start (or stop starting) Talkist with Hyprland. XDG autostart entries are
/// ignored by Hyprland unless something like uwsm runs them.
pub fn set_hypr_autostart(enabled: bool) -> Result<(), String> {
    let dir = hypr_dir().ok_or("cannot find the config directory")?;
    let syntax = detect_syntax(&dir)
        .ok_or_else(|| format!("no hyprland.lua or hyprland.conf in {}", dir.display()))?;
    let ours = dir.join(syntax.file_name());
    let binds = read_ours(syntax, &ours).0;
    write_ours(syntax, &ours, &binds, enabled)?;
    ensure_included(syntax, &dir.join(syntax.main_file()), &ours)
}

/// Append the include line to the user's main config once.
fn ensure_included(
    syntax: Syntax,
    main_conf: &std::path::Path,
    ours: &std::path::Path,
) -> Result<(), String> {
    let existing = std::fs::read_to_string(main_conf)
        .map_err(|e| format!("cannot read {}: {e}", main_conf.display()))?;
    if existing.lines().any(|l| syntax.is_include_line(l)) {
        return Ok(());
    }
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(main_conf)
        .map_err(|e| format!("cannot update {}: {e}", main_conf.display()))?;
    let sep = if existing.is_empty() || existing.ends_with('\n') { "" } else { "\n" };
    let line = syntax.include_line(ours);
    write!(
        f,
        "{sep}\n{} Talkist push-to-talk key (managed by `talkist bind`)\n{line}\n",
        syntax.comment()
    )
    .map_err(|e| format!("cannot update {}: {e}", main_conf.display()))?;
    println!("Added `{line}` to {}", main_conf.display());
    Ok(())
}

fn reload_hyprland() {
    match std::process::Command::new("hyprctl").arg("reload").output() {
        Ok(o) if o.status.success() => {}
        _ => eprintln!("talkist: `hyprctl reload` failed; reload Hyprland to apply"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(s: &str) -> (String, String) {
        let k = parse_key_spec(s).unwrap();
        (k.mods.join(" "), k.key)
    }

    #[test]
    fn parses_key_specs() {
        assert_eq!(spec("/"), ("".into(), "slash".into()));
        assert_eq!(spec("F9"), ("".into(), "F9".into()));
        assert_eq!(spec("super+shift+/"), ("SUPER SHIFT".into(), "slash".into()));
        assert_eq!(spec("CTRL++"), ("CTRL".into(), "plus".into()));
        assert_eq!(spec("Control_R"), ("".into(), "Control_R".into()));
        assert_eq!(spec("ALT + D"), ("ALT".into(), "d".into()));
        assert!(parse_key_spec("HYPER+x").is_err());
        assert!(parse_key_spec("SUPER+").is_err());
    }

    #[test]
    fn writes_press_and_release_binds() {
        let k = parse_key_spec("SUPER+/").unwrap();
        assert_eq!(
            binding_lines(Syntax::Lua, &k, "/usr/bin/talkist"),
            "hl.bind(\"SUPER + slash\", hl.dsp.exec_cmd(\"/usr/bin/talkist toggle\"))\n\
             hl.bind(\"SUPER + slash\", hl.dsp.exec_cmd(\"/usr/bin/talkist stop\"), { release = true })\n"
        );
        assert_eq!(
            binding_lines(Syntax::Conf, &k, "/usr/bin/talkist"),
            "bind = SUPER, slash, exec, /usr/bin/talkist toggle\n\
             bindr = SUPER, slash, exec, /usr/bin/talkist stop\n"
        );
        assert_eq!(
            sway_lines(&k, "talkist"),
            "bindsym --no-repeat Mod4+slash exec talkist toggle\n\
             bindsym --release Mod4+slash exec talkist stop\n"
        );
    }

    #[test]
    fn labels_binds() {
        assert_eq!(bind_label("SUPER + backslash"), "Super+\\");
        assert_eq!(bind_label("F9"), "F9");
        assert_eq!(bind_label("CTRL+SHIFT+space"), "Ctrl+Shift+Space");
        assert_eq!(bind_label("SUPER+v"), "Super+V");
        assert_eq!(bind_label("Control_R"), "Control_R");
    }

    #[test]
    fn keeps_binds_and_autostart_apart() {
        let dir = std::env::temp_dir().join(format!("talkist-cli-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ours = dir.join("talkist.lua");
        let k = parse_key_spec("F9").unwrap();
        let binds = binding_lines(Syntax::Lua, &k, "/usr/bin/talkist");
        write_ours(Syntax::Lua, &ours, &binds, true).unwrap();
        assert_eq!(read_ours(Syntax::Lua, &ours), (binds.clone(), true));
        write_ours(Syntax::Lua, &ours, &binds, false).unwrap();
        assert_eq!(read_ours(Syntax::Lua, &ours), (binds, false));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn flags_keys_that_type() {
        assert!(types_text(&parse_key_spec("/").unwrap()));
        assert!(types_text(&parse_key_spec("a").unwrap()));
        assert!(!types_text(&parse_key_spec("SUPER+/").unwrap()));
        assert!(!types_text(&parse_key_spec("F9").unwrap()));
    }
}
