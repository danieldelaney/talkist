// Global shortcut backends: X11 (global-hotkey), Wayland (XDG GlobalShortcuts
// portal), and Hyprland (config-file binds + CLI socket).
pub mod hyprland;
pub mod portal;
pub mod x11;

use gdk::keys::constants as key;
use gdk::ModifierType;

pub const DEFAULT_HOTKEY: &str = "F9";

/// Format a stored shortcut string (e.g. `Ctrl+Backquote`, `Caps_Lock`) into a
/// clean human-readable label (`Ctrl+\``, `Caps Lock`).
pub fn format_display(raw: &str) -> String {
    if raw.eq_ignore_ascii_case("not set") {
        return "Not set".to_string();
    }
    raw.split('+')
        .map(|part| match part.trim() {
            "CapsLock" | "Caps_Lock" => "Caps Lock".to_string(),
            "BackSpace" | "Backspace" => "Backspace".to_string(),
            "PageUp" => "Page Up".to_string(),
            "PageDown" => "Page Down".to_string(),
            "ArrowUp" => "Up".to_string(),
            "ArrowDown" => "Down".to_string(),
            "ArrowLeft" => "Left".to_string(),
            "ArrowRight" => "Right".to_string(),
            "Backquote" => "`".to_string(),
            "Minus" => "-".to_string(),
            "Equal" => "=".to_string(),
            "BracketLeft" => "[".to_string(),
            "BracketRight" => "]".to_string(),
            "Backslash" => "\\".to_string(),
            "Semicolon" => ";".to_string(),
            "Quote" => "'".to_string(),
            "Comma" => ",".to_string(),
            "Period" => ".".to_string(),
            "Slash" => "/".to_string(),
            other => other.to_string(),
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// Convert a GTK key-press event into Talkist's canonical shortcut string
/// (compatible with both `global-hotkey` parsing and `hyprland::apply_bind`),
/// or `None` for bare modifier keys or unsupported keys.
pub fn shortcut_from_gdk(keyval: gdk::keys::Key, state: ModifierType) -> Option<String> {
    if is_modifier_keyval(keyval) {
        return None;
    }
    let key_name = gdk_key_name(keyval)?;
    let mut parts = Vec::new();
    if state.contains(ModifierType::CONTROL_MASK) {
        parts.push("Ctrl");
    }
    if state.contains(ModifierType::MOD1_MASK) {
        parts.push("Alt");
    }
    if state.contains(ModifierType::SHIFT_MASK) {
        parts.push("Shift");
    }
    if state.contains(ModifierType::SUPER_MASK) || state.contains(ModifierType::META_MASK) {
        parts.push("Super");
    }
    parts.push(key_name);
    Some(parts.join("+"))
}

pub fn is_modifier_keyval(k: gdk::keys::Key) -> bool {
    matches!(
        k,
        key::Shift_L
            | key::Shift_R
            | key::Control_L
            | key::Control_R
            | key::Alt_L
            | key::Alt_R
            | key::Meta_L
            | key::Meta_R
            | key::Super_L
            | key::Super_R
            | key::Hyper_L
            | key::Hyper_R
            | key::ISO_Level3_Shift
    )
}

fn gdk_key_name(k: gdk::keys::Key) -> Option<&'static str> {
    match k {
        key::F1 => Some("F1"),
        key::F2 => Some("F2"),
        key::F3 => Some("F3"),
        key::F4 => Some("F4"),
        key::F5 => Some("F5"),
        key::F6 => Some("F6"),
        key::F7 => Some("F7"),
        key::F8 => Some("F8"),
        key::F9 => Some("F9"),
        key::F10 => Some("F10"),
        key::F11 => Some("F11"),
        key::F12 => Some("F12"),
        key::Caps_Lock => Some("CapsLock"),
        key::space => Some("Space"),
        key::Tab | key::ISO_Left_Tab => Some("Tab"),
        key::BackSpace => Some("Backspace"),
        key::Insert => Some("Insert"),
        key::Delete => Some("Delete"),
        key::Home => Some("Home"),
        key::End => Some("End"),
        key::Page_Up => Some("PageUp"),
        key::Page_Down => Some("PageDown"),
        key::Up => Some("Up"),
        key::Down => Some("Down"),
        key::Left => Some("Left"),
        key::Right => Some("Right"),
        key::grave | key::asciitilde => Some("Backquote"),
        key::minus | key::underscore => Some("Minus"),
        key::equal | key::plus => Some("Equal"),
        key::bracketleft | key::braceleft => Some("BracketLeft"),
        key::bracketright | key::braceright => Some("BracketRight"),
        key::backslash | key::bar => Some("Backslash"),
        key::semicolon | key::colon => Some("Semicolon"),
        key::apostrophe | key::quotedbl => Some("Quote"),
        key::comma | key::less => Some("Comma"),
        key::period | key::greater => Some("Period"),
        key::slash | key::question => Some("Slash"),
        key::a | key::A => Some("A"),
        key::b | key::B => Some("B"),
        key::c | key::C => Some("C"),
        key::d | key::D => Some("D"),
        key::e | key::E => Some("E"),
        key::f | key::F => Some("F"),
        key::g | key::G => Some("G"),
        key::h | key::H => Some("H"),
        key::i | key::I => Some("I"),
        key::j | key::J => Some("J"),
        key::k | key::K => Some("K"),
        key::l | key::L => Some("L"),
        key::m | key::M => Some("M"),
        key::n | key::N => Some("N"),
        key::o | key::O => Some("O"),
        key::p | key::P => Some("P"),
        key::q | key::Q => Some("Q"),
        key::r | key::R => Some("R"),
        key::s | key::S => Some("S"),
        key::t | key::T => Some("T"),
        key::u | key::U => Some("U"),
        key::v | key::V => Some("V"),
        key::w | key::W => Some("W"),
        key::x | key::X => Some("X"),
        key::y | key::Y => Some("Y"),
        key::z | key::Z => Some("Z"),
        key::_0 | key::parenright => Some("0"),
        key::_1 | key::exclam => Some("1"),
        key::_2 | key::at => Some("2"),
        key::_3 | key::numbersign => Some("3"),
        key::_4 | key::dollar => Some("4"),
        key::_5 | key::percent => Some("5"),
        key::_6 | key::asciicircum => Some("6"),
        key::_7 | key::ampersand => Some("7"),
        key::_8 | key::asterisk => Some("8"),
        key::_9 | key::parenleft => Some("9"),
        _ => None,
    }
}

/// Convert Talkist's canonical shortcut string (e.g. `Super+Slash`,
/// `CapsLock`) into a `hyprland::parse_key_spec` input string.
pub fn to_hyprland_spec(shortcut: &str) -> String {
    shortcut
        .split('+')
        .map(|part| match part.trim() {
            "CapsLock" => "Caps_Lock",
            "Space" => "space",
            "Backspace" => "BackSpace",
            "PageUp" => "Page_Up",
            "PageDown" => "Page_Down",
            "Backquote" => "`",
            "Minus" => "-",
            "Equal" => "=",
            "BracketLeft" => "[",
            "BracketRight" => "]",
            "Backslash" => "\\",
            "Semicolon" => ";",
            "Quote" => "'",
            "Comma" => ",",
            "Period" => ".",
            "Slash" => "/",
            other => other,
        })
        .collect::<Vec<_>>()
        .join("+")
}

#[cfg(test)]
mod tests {
    use super::*;
    use global_hotkey::hotkey::HotKey;

    #[test]
    fn formats_hotkey_names() {
        assert_eq!(format_display("F9"), "F9");
        assert_eq!(format_display("CapsLock"), "Caps Lock");
        assert_eq!(format_display("Ctrl+Caps_Lock"), "Ctrl+Caps Lock");
        assert_eq!(format_display("Ctrl+Shift+Space"), "Ctrl+Shift+Space");
        assert_eq!(format_display("Ctrl+Backquote"), "Ctrl+`");
        assert_eq!(format_display("Not set"), "Not set");
    }

    #[test]
    fn canonical_keys_parse_as_x11_hotkeys() {
        let keys = [
            "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
            "CapsLock", "Space", "Tab", "Backspace", "Insert", "Delete", "Home", "End",
            "PageUp", "PageDown", "Up", "Down", "Left", "Right",
            "Backquote", "Minus", "Equal", "BracketLeft", "BracketRight",
            "Backslash", "Semicolon", "Quote", "Comma", "Period", "Slash",
            "A", "Z", "0", "9",
            "Ctrl+Shift+Space", "Alt+F9", "Super+Backquote",
        ];
        for key in keys {
            assert!(
                key.parse::<HotKey>().is_ok(),
                "expected {key:?} to parse as HotKey"
            );
        }
    }

    #[test]
    fn maps_gdk_keyvals_to_canonical_shortcuts() {
        assert_eq!(
            shortcut_from_gdk(key::F9, ModifierType::empty()).as_deref(),
            Some("F9")
        );
        assert_eq!(
            shortcut_from_gdk(key::slash, ModifierType::SUPER_MASK).as_deref(),
            Some("Super+Slash")
        );
        assert_eq!(
            shortcut_from_gdk(key::space, ModifierType::CONTROL_MASK | ModifierType::SHIFT_MASK)
                .as_deref(),
            Some("Ctrl+Shift+Space")
        );
        assert_eq!(shortcut_from_gdk(key::Control_L, ModifierType::empty()), None);
    }

    #[test]
    fn maps_canonical_shortcuts_to_hyprland_specs() {
        assert_eq!(to_hyprland_spec("Super+Slash"), "Super+/");
        assert_eq!(to_hyprland_spec("CapsLock"), "Caps_Lock");
        assert_eq!(to_hyprland_spec("Ctrl+Backquote"), "Ctrl+`");
    }
}
