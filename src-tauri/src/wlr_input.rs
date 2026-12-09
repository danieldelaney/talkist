// Text insertion for wlroots-style compositors (Hyprland, Sway, Niri, ...)
// that lack the RemoteDesktop portal.
//
// 1. zwp_input_method_v2: become the input method for a moment and commit the
//    transcript straight into the focused text field. No key events, so the
//    user's keybinds and keyboard layout cannot interfere, and any Unicode
//    goes through intact. Works in apps that implement text-input-v3 (GTK,
//    Qt, Firefox, Chromium/Electron on native Wayland, foot, ...).
// 2. zwp_virtual_keyboard_v1: for apps without text-input (XWayland,
//    most terminals), type the text with a private keymap that holds exactly
//    the characters needed, uploaded once per transcript.

use anyhow::{anyhow, Context, Result};
use std::collections::HashMap;
use std::io::Write;
use std::os::fd::AsFd;
use std::time::{Duration, Instant};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
    zwp_input_method_v2::{self, ZwpInputMethodV2},
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};

/// How long to wait for the compositor to activate a fresh input method on
/// the focused text field before deciding the app has no text-input support.
const ACTIVATE_TIMEOUT: Duration = Duration::from_millis(300);
/// Distinct characters per uploaded keymap (keycodes 9..=254 are usable).
const KEYMAP_CHARS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    InputMethod,
    VirtualKeyboard,
}

#[derive(Default)]
struct State {
    pending_active: bool,
    active: bool,
    done_count: u32,
    unavailable: bool,
}

/// Insert `text` at the cursor of the focused window.
pub fn insert_text(text: &str) -> Result<Method> {
    let conn = Connection::connect_to_env().context("cannot connect to the Wayland display")?;
    let (globals, mut queue) =
        registry_queue_init::<State>(&conn).context("Wayland registry init failed")?;
    let qh = queue.handle();
    let mut state = State::default();

    let seat: wl_seat::WlSeat = globals
        .bind(&qh, 1..=7, ())
        .context("compositor has no wl_seat")?;
    let im_mgr: Option<ZwpInputMethodManagerV2> = globals.bind(&qh, 1..=1, ()).ok();
    let vk_mgr: Option<ZwpVirtualKeyboardManagerV1> = globals.bind(&qh, 1..=1, ()).ok();

    if let Some(mgr) = &im_mgr {
        match commit_via_input_method(mgr, &seat, &mut queue, &qh, &mut state, text) {
            Ok(true) => return Ok(Method::InputMethod),
            Ok(false) => {}
            Err(e) => eprintln!("input-method insert failed: {e:#}"),
        }
    }

    let Some(vk_mgr) = &vk_mgr else {
        return Err(anyhow!(
            "focused app accepts no input-method text and the compositor has no virtual keyboard"
        ));
    };
    type_via_virtual_keyboard(vk_mgr, &seat, &mut queue, &qh, &mut state, text)?;
    Ok(Method::VirtualKeyboard)
}

/// Returns Ok(false) when the focused app never enabled text input (or
/// another input method such as fcitx5/ibus owns the seat).
fn commit_via_input_method(
    mgr: &ZwpInputMethodManagerV2,
    seat: &wl_seat::WlSeat,
    queue: &mut EventQueue<State>,
    qh: &QueueHandle<State>,
    state: &mut State,
    text: &str,
) -> Result<bool> {
    let im = mgr.get_input_method(seat, qh, ());
    let deadline = Instant::now() + ACTIVATE_TIMEOUT;
    loop {
        queue.roundtrip(state)?;
        if state.unavailable {
            eprintln!("input method slot is taken (fcitx5/ibus running?)");
            im.destroy();
            queue.roundtrip(state)?;
            return Ok(false);
        }
        if state.active || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if !state.active {
        im.destroy();
        queue.roundtrip(state)?;
        return Ok(false);
    }
    im.commit_string(text.to_string());
    im.commit(state.done_count);
    queue.roundtrip(state)?;
    im.destroy();
    queue.roundtrip(state)?;
    Ok(true)
}

fn type_via_virtual_keyboard(
    mgr: &ZwpVirtualKeyboardManagerV1,
    seat: &wl_seat::WlSeat,
    queue: &mut EventQueue<State>,
    qh: &QueueHandle<State>,
    state: &mut State,
    text: &str,
) -> Result<()> {
    let vk = mgr.create_virtual_keyboard(seat, qh, ());
    let start = Instant::now();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        // Gather a run of text whose distinct characters fit one keymap.
        let mut codes: HashMap<char, u32> = HashMap::new();
        let mut j = i;
        while j < chars.len() {
            let c = chars[j];
            if !codes.contains_key(&c) {
                if codes.len() == KEYMAP_CHARS {
                    break;
                }
                // evdev keycode; the keymap adds 8 to get the xkb keycode.
                let next = codes.len() as u32 + 1;
                codes.insert(c, next);
            }
            j += 1;
        }
        let keymap = build_keymap(&codes);
        let file = keymap_file(&keymap)?;
        // WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1 = 1; size includes the NUL.
        vk.keymap(1, file.as_fd(), keymap.len() as u32 + 1);
        queue.roundtrip(state)?;

        for (n, c) in chars[i..j].iter().enumerate() {
            let code = codes[c];
            let t = start.elapsed().as_millis() as u32;
            vk.key(t, code, 1);
            vk.key(t, code, 0);
            if n % 32 == 31 {
                queue.roundtrip(state)?;
            }
        }
        queue.roundtrip(state)?;
        i = j;
    }
    vk.destroy();
    queue.roundtrip(state)?;
    Ok(())
}

fn keysym_name(c: char) -> String {
    match c {
        '\n' => "Return".into(),
        '\t' => "Tab".into(),
        _ => format!("U{:04X}", c as u32),
    }
}

fn build_keymap(codes: &HashMap<char, u32>) -> String {
    let max = codes.values().copied().max().unwrap_or(1) + 8;
    let mut entries: Vec<(char, u32)> = codes.iter().map(|(c, k)| (*c, *k)).collect();
    entries.sort_by_key(|(_, k)| *k);
    let mut s = String::from("xkb_keymap {\nxkb_keycodes \"talkist\" {\nminimum = 8;\n");
    s += &format!("maximum = {};\n", max.max(9));
    for (_, k) in &entries {
        s += &format!("<K{k}> = {};\n", k + 8);
    }
    s += "};\nxkb_types \"talkist\" { include \"complete\" };\n";
    s += "xkb_compatibility \"talkist\" { include \"complete\" };\n";
    s += "xkb_symbols \"talkist\" {\n";
    for (c, k) in &entries {
        s += &format!("key <K{k}> {{[ {} ]}};\n", keysym_name(*c));
    }
    s += "};\n};\n";
    s
}

fn keymap_file(keymap: &str) -> Result<std::fs::File> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let path = dir.join(format!("talkist-keymap-{}", std::process::id()));
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .context("cannot create keymap file")?;
    let _ = std::fs::remove_file(&path);
    f.write_all(keymap.as_bytes())?;
    f.write_all(&[0])?;
    f.flush()?;
    Ok(f)
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpInputMethodV2, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwpInputMethodV2,
        event: zwp_input_method_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_input_method_v2::Event::Activate => state.pending_active = true,
            zwp_input_method_v2::Event::Deactivate => state.pending_active = false,
            zwp_input_method_v2::Event::Done => {
                state.done_count = state.done_count.wrapping_add(1);
                state.active = state.pending_active;
            }
            zwp_input_method_v2::Event::Unavailable => state.unavailable = true,
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(State: ignore wl_seat::WlSeat);
wayland_client::delegate_noop!(State: ZwpInputMethodManagerV2);
wayland_client::delegate_noop!(State: ZwpVirtualKeyboardManagerV1);
wayland_client::delegate_noop!(State: ZwpVirtualKeyboardV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keymap_lists_every_char() {
        let mut codes = HashMap::new();
        codes.insert('a', 1);
        codes.insert('/', 2);
        codes.insert('é', 3);
        codes.insert('\n', 4);
        let km = build_keymap(&codes);
        assert!(km.contains("maximum = 12;"));
        assert!(km.contains("<K1> = 9;"));
        assert!(km.contains("key <K1> {[ U0061 ]};"));
        assert!(km.contains("key <K2> {[ U002F ]};"));
        assert!(km.contains("key <K3> {[ U00E9 ]};"));
        assert!(km.contains("key <K4> {[ Return ]};"));
    }
}
