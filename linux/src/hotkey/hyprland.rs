// Hyprland key binding & autostart configuration.
//
// Hyprland 0.5x+ reads `~/.config/hypr/hyprland.lua`; older releases read
// `hyprland.conf` (hyprlang). Talkist writes its binds and autostart line to a
// separate `talkist.lua` / `talkist.conf` and appends one include line to the
// user's main config at most once.
use std::io::Write;
use std::path::{Path, PathBuf};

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

    fn include_line(self, ours: &Path) -> String {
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
            Syntax::Lua => {
                format!("hl.on(\"hyprland.start\", function() hl.exec_cmd(\"{exe}\") end)\n")
            }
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

pub fn is_hyprland() -> bool {
    std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
}

fn hypr_dir() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("hypr"))
}

fn detect_syntax(dir: &Path) -> Option<Syntax> {
    [Syntax::Lua, Syntax::Conf]
        .into_iter()
        .find(|s| dir.join(s.main_file()).exists())
}

pub struct KeySpec {
    mods: Vec<&'static str>,
    key: String,
}

impl KeySpec {
    pub fn display(&self) -> String {
        let mut parts: Vec<&str> = self.mods.clone();
        parts.push(&self.key);
        parts.join("+")
    }
}

/// Parse "SUPER+SHIFT+/" into modifiers and an xkb keysym name ("slash").
pub fn parse_key_spec(spec: &str) -> Result<KeySpec, String> {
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
            _ => {
                return Err(format!(
                    "unknown modifier {m:?} (use SUPER, SHIFT, CTRL, ALT)"
                ))
            }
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

fn types_text(k: &KeySpec) -> bool {
    k.mods.is_empty()
        && (k.key.chars().count() == 1
            || matches!(
                k.key.as_str(),
                "slash"
                    | "backslash"
                    | "period"
                    | "comma"
                    | "semicolon"
                    | "apostrophe"
                    | "grave"
                    | "minus"
                    | "equal"
                    | "plus"
                    | "bracketleft"
                    | "bracketright"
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

/// Bind `spec` in Hyprland's config and reload Hyprland (used by the native
/// GTK keycap picker on Hyprland).
pub fn apply_bind(spec: &str) -> Result<(), String> {
    if crate::portal::is_flatpak() {
        return Err("Run `talkist bind <key>` outside Flatpak".into());
    }
    let k = parse_key_spec(spec)?;
    let dir = hypr_dir().ok_or("cannot find the config directory")?;
    let syntax = detect_syntax(&dir)
        .ok_or_else(|| format!("no hyprland.lua or hyprland.conf in {}", dir.display()))?;
    let exe = exec_command();
    let lines = binding_lines(syntax, &k, &exe);
    let ours = dir.join(syntax.file_name());
    let autostart = read_ours(syntax, &ours).1;
    write_ours(syntax, &ours, &lines, autostart)?;
    ensure_included(syntax, &dir.join(syntax.main_file()), &ours)?;
    reload_hyprland();
    Ok(())
}

/// CLI entrypoint for `talkist bind [KEY]`.
pub fn cli_bind(spec: Option<&str>) -> i32 {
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
        println!(
            "Add this to {}:\n\n{lines}",
            dir.join(syntax.main_file()).display()
        );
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
    crate::cli::refresh_running_app();
    println!(
        "Bound {}: hold it to talk, release to insert the text.",
        k.display()
    );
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
        (!body.is_empty())
            .then(|| format!("Current binding ({}):\n{}", path.display(), body.join("\n")))
    });
    println!("{}", current.unwrap_or_else(|| "No key is bound.".into()));
    println!("\nUsage: talkist bind KEY   e.g. F9, SUPER+/, Control_R");
    println!("A key bound without modifiers stops typing in other apps.");
}

/// CLI entrypoint for `talkist unbind`.
pub fn cli_unbind() -> i32 {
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
            let autostart = read_ours(syntax, &ours).1;
            if let Err(e) = write_ours(syntax, &ours, "", autostart) {
                eprintln!("talkist: {e}");
                return 1;
            }
        }
    }
    reload_hyprland();
    crate::cli::refresh_running_app();
    println!("Talkist key binding removed.");
    0
}

fn read_ours(syntax: Syntax, ours: &Path) -> (String, bool) {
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

fn write_ours(syntax: Syntax, ours: &Path, binds: &str, autostart: bool) -> Result<(), String> {
    let mut text = syntax.header().to_string();
    text.push_str(binds);
    if autostart {
        text.push_str(&syntax.autostart_line(&exec_command()));
    }
    std::fs::write(ours, text).map_err(|e| format!("cannot write {}: {e}", ours.display()))
}

pub fn autostart_enabled() -> Option<bool> {
    if !is_hyprland() || crate::portal::is_flatpak() {
        return None;
    }
    let dir = hypr_dir()?;
    let Some(syntax) = detect_syntax(&dir) else {
        return Some(false);
    };
    Some(read_ours(syntax, &dir.join(syntax.file_name())).1)
}

pub fn bound_key() -> Option<String> {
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
                let mods = fields
                    .next()?
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join("+");
                format!("{mods}+{}", fields.next()?.trim())
            }
        };
        Some(bind_label(&spec))
    })();
    Some(found.unwrap_or_else(|| "Not set".into()))
}

pub fn set_autostart(enabled: bool) -> Result<(), String> {
    let dir = hypr_dir().ok_or("cannot find the config directory")?;
    let syntax = detect_syntax(&dir)
        .ok_or_else(|| format!("no hyprland.lua or hyprland.conf in {}", dir.display()))?;
    let ours = dir.join(syntax.file_name());
    let binds = read_ours(syntax, &ours).0;
    write_ours(syntax, &ours, &binds, enabled)?;
    ensure_included(syntax, &dir.join(syntax.main_file()), &ours)
}

fn ensure_included(syntax: Syntax, main_conf: &Path, ours: &Path) -> Result<(), String> {
    let existing = std::fs::read_to_string(main_conf)
        .map_err(|e| format!("cannot read {}: {e}", main_conf.display()))?;
    if existing.lines().any(|l| syntax.is_include_line(l)) {
        return Ok(());
    }
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(main_conf)
        .map_err(|e| format!("cannot update {}: {e}", main_conf.display()))?;
    let sep = if existing.is_empty() || existing.ends_with('\n') {
        ""
    } else {
        "\n"
    };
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
        assert_eq!(
            spec("super+shift+/"),
            ("SUPER SHIFT".into(), "slash".into())
        );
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
        let dir = std::env::temp_dir().join(format!("talkist-hypr-test-{}", std::process::id()));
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
