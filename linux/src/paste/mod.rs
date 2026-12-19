// Text insertion at the cursor across X11, Wayland RemoteDesktop portal, and
// wlroots compositors (input-method / virtual-keyboard / XWayland XTEST).
pub mod portal;
pub mod wlroots;
mod x11;

use anyhow::Result;

pub use portal::WaylandPaster as WaylandPasteHandle;

/// Clipboard handle + key synthesizer. Keep one alive for the process
/// lifetime so clipboard ownership keeps serving paste requests.
pub struct Paster {
    backend: Backend,
}

enum Backend {
    X11 { clip: arboard::Clipboard },
    Wayland(WaylandPasteHandle),
}

impl Paster {
    pub fn new(wayland: Option<WaylandPasteHandle>) -> Result<Self> {
        if crate::portal::session_is_wayland() {
            let wp = wayland.unwrap_or_else(|| WaylandPasteHandle::spawn(|| {}));
            return Ok(Self {
                backend: Backend::Wayland(wp),
            });
        }
        Ok(Self {
            backend: Backend::X11 {
                clip: arboard::Clipboard::new()?,
            },
        })
    }

    pub fn paste(&mut self, text: &str) -> Result<()> {
        match &mut self.backend {
            Backend::X11 { clip } => x11::paste(clip, text),
            Backend::Wayland(wp) => wp.paste(text),
        }
    }
}

pub(crate) fn is_terminal_class(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "gnome-terminal"
            | "gnome-terminal-server"
            | "kgx"
            | "org.gnome.console"
            | "ptyxis"
            | "org.gnome.ptyxis"
            | "alacritty"
            | "kitty"
            | "wezterm"
            | "org.wezfurlong.wezterm"
            | "foot"
            | "konsole"
            | "xfce4-terminal"
            | "mate-terminal"
            | "tilix"
            | "terminator"
            | "urxvt"
            | "rxvt"
            | "xterm"
            | "uxterm"
            | "st"
            | "st-256color"
            | "ghostty"
            | "com.mitchellh.ghostty"
            | "rio"
            | "warp"
            | "dev.warp.warp"
            | "hyper"
            | "tabby"
            | "sakura"
            | "lxterminal"
            | "qterminal"
            | "guake"
            | "tilda"
            | "yakuake"
            | "cool-retro-term"
            | "terminology"
            | "blackbox"
            | "contour"
            | "zutty"
    )
}

#[cfg(test)]
mod tests {
    use super::is_terminal_class;

    #[test]
    fn terminal_class_detection() {
        assert!(is_terminal_class("Gnome-terminal"));
        assert!(is_terminal_class("kitty"));
        assert!(is_terminal_class("Alacritty"));
        assert!(is_terminal_class("com.mitchellh.ghostty"));
        assert!(!is_terminal_class("firefox"));
        assert!(!is_terminal_class("Code"));
    }
}
