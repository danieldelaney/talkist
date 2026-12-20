// Text insertion for wlroots-style compositors (Hyprland, Sway, Niri, ...)
// that lack the RemoteDesktop portal.
//
// 1. zwp_input_method_v2: become the input method for a moment and commit the
//    transcript straight into the focused text field. No key events, so the
//    user's keybinds and keyboard layout cannot interfere, and any Unicode
//    goes through intact. Works in apps that implement text-input-v3 (GTK,
//    Qt, Firefox, Chromium/Electron on native Wayland, foot, ...).
// 2. zwp_virtual_keyboard_v1: for apps without text-input (XWayland,
//    most terminals), type the text as key presses. Characters the seat's
//    own keymap can produce are typed with that keymap: XWayland never picks
//    up a keymap uploaded by a virtual keyboard and reads keycodes with the
//    seat's layout. Characters the layout lacks are typed with a private
//    keymap holding exactly those characters; native Wayland clients honour
//    it, XWayland ones do not.
// 3. XTEST, when the focused window is an XWayland one (Hyprland and Sway can
//    tell): the text goes to XWayland's own X server, the way xdotool types.
//    Characters the layout lacks are bound to spare X keycodes for the
//    moment, which X clients do pick up, so they arrive intact too.

use anyhow::{anyhow, Context, Result};
use std::collections::HashMap;
use std::io::Write;
use std::os::fd::AsFd;
use std::time::{Duration, Instant};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use std::os::fd::OwnedFd;
use wayland_client::protocol::{wl_keyboard, wl_registry, wl_seat};
use wayland_client::{Proxy, WEnum};
use xkbcommon::xkb;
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
    Xtest,
    VirtualKeyboard,
}

#[derive(Default)]
struct State {
    pending_active: bool,
    active: bool,
    done_count: u32,
    unavailable: bool,
    seat_keymap: Option<(OwnedFd, u32)>,
}

/// The seat's keymap as text, and how to type each character it can produce:
/// evdev keycode plus the modifier mask to hold.
struct SeatKeymap {
    text: String,
    keys: HashMap<char, (u32, u32)>,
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

    if focused_is_xwayland() {
        match type_via_xtest(text) {
            Ok(()) => return Ok(Method::Xtest),
            Err(e) => eprintln!("XTEST typing into XWayland failed: {e:#}"),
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
    let seat_km = match seat_keymap(seat, queue, qh, state) {
        Ok(km) => km,
        Err(e) => {
            eprintln!("cannot read the seat keymap, typing with a private one: {e:#}");
            None
        }
    };
    let in_seat = |c: &char| seat_km.as_ref().is_some_and(|km| km.keys.contains_key(c));

    let vk = mgr.create_virtual_keyboard(seat, qh, ());
    let start = Instant::now();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if let (Some(km), true) = (&seat_km, in_seat(&chars[i])) {
            let j = (i..chars.len()).find(|&j| !in_seat(&chars[j])).unwrap_or(chars.len());
            let file = keymap_file(&km.text)?;
            vk.keymap(1, file.as_fd(), km.text.len() as u32 + 1);
            let mut mods = 0;
            for (n, c) in chars[i..j].iter().enumerate() {
                let (code, want) = km.keys[c];
                if want != mods {
                    vk.modifiers(want, 0, 0, 0);
                    mods = want;
                }
                let t = start.elapsed().as_millis() as u32;
                vk.key(t, code, 1);
                vk.key(t, code, 0);
                if n % 32 == 31 {
                    queue.roundtrip(state)?;
                }
            }
            if mods != 0 {
                vk.modifiers(0, 0, 0, 0);
            }
            queue.roundtrip(state)?;
            i = j;
            continue;
        }

        // A run of characters the seat keymap lacks, whose distinct
        // characters fit one private keymap.
        let mut codes: HashMap<char, u32> = HashMap::new();
        let mut j = i;
        while j < chars.len() && !in_seat(&chars[j]) {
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

/// Whether the focused window belongs to XWayland. Only Hyprland and Sway
/// can say; elsewhere this is false and the virtual keyboard is used.
fn focused_is_xwayland() -> bool {
    use std::process::Command;
    let json = |cmd: &mut Command| -> Option<serde_json::Value> {
        let out = cmd.output().ok().filter(|o| o.status.success())?;
        serde_json::from_slice(&out.stdout).ok()
    };
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        return json(Command::new("hyprctl").args(["activewindow", "-j"]))
            .and_then(|w| w.get("xwayland")?.as_bool())
            .unwrap_or(false);
    }
    if std::env::var_os("SWAYSOCK").is_some() {
        fn focused(n: &serde_json::Value) -> Option<&serde_json::Value> {
            if n.get("focused")?.as_bool() == Some(true) {
                return Some(n);
            }
            ["nodes", "floating_nodes"]
                .iter()
                .filter_map(|k| n.get(*k)?.as_array())
                .flatten()
                .find_map(focused)
        }
        return json(Command::new("swaymsg").args(["-t", "get_tree", "-r"]))
            .as_ref()
            .and_then(focused)
            .and_then(|n| n.get("shell")?.as_str().map(|s| s == "xwayland"))
            .unwrap_or(false);
    }
    false
}

/// Type into the focused XWayland window through the X server's XTEST
/// extension. enigo binds characters the layout lacks to unused X keycodes
/// and unbinds them when dropped.
fn type_via_xtest(text: &str) -> Result<()> {
    use enigo::{Direction, Enigo, Key, Keyboard, Settings};
    if std::env::var_os("DISPLAY").is_none() {
        return Err(anyhow!("DISPLAY is not set"));
    }
    let mut en = Enigo::new(&Settings::default()).context("cannot connect to XWayland")?;
    // The first key event after X switches to the XTEST keyboard gets lost
    // (seen on a fresh Xwayland under Sway): spend it on a bare Shift tap.
    en.key(Key::Shift, Direction::Click)?;
    std::thread::sleep(Duration::from_millis(30));
    for (n, line) in text.split('\n').enumerate() {
        if n > 0 {
            en.key(Key::Return, Direction::Click)?;
        }
        if !line.is_empty() {
            en.text(line)?;
        }
    }
    // X clients turn keycodes into characters with their own copy of the
    // keymap; let them handle the events before the temporary bindings go.
    std::thread::sleep(Duration::from_millis(150));
    Ok(())
}

/// Fetch the seat's current keymap (sent on every new wl_keyboard).
fn seat_keymap(
    seat: &wl_seat::WlSeat,
    queue: &mut EventQueue<State>,
    qh: &QueueHandle<State>,
    state: &mut State,
) -> Result<Option<SeatKeymap>> {
    let kb = seat.get_keyboard(qh, ());
    queue.roundtrip(state)?;
    if kb.version() >= 3 {
        kb.release();
    }
    let Some((fd, size)) = state.seat_keymap.take() else {
        return Ok(None);
    };
    let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    // Safety: the fd and size come straight from the wl_keyboard keymap event.
    let keymap = unsafe {
        xkb::Keymap::new_from_fd(
            &ctx,
            fd,
            size as usize,
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
    }
    .context("cannot map the seat keymap")?
    .ok_or_else(|| anyhow!("cannot compile the seat keymap"))?;
    Ok(Some(SeatKeymap {
        text: keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1),
        keys: typeable_chars(&keymap),
    }))
}

/// Map each character the keymap's first layout produces to the evdev
/// keycode and modifier mask that type it, preferring fewer modifiers and
/// lower keycodes (main block over keypad).
fn typeable_chars(keymap: &xkb::Keymap) -> HashMap<char, (u32, u32)> {
    let bit = |name: &str| match keymap.mod_get_index(name) {
        xkb::MOD_INVALID => None,
        i => Some(1u32 << i),
    };
    let shift = bit(xkb::MOD_NAME_SHIFT);
    let level3 = bit("Mod5");
    let mut combos = vec![0];
    combos.extend(shift);
    combos.extend(level3);
    if let (Some(s), Some(l)) = (shift, level3) {
        combos.push(s | l);
    }

    let mut keys = HashMap::new();
    let (min, max) = (keymap.min_keycode().raw(), keymap.max_keycode().raw());
    for mods in combos {
        let mut st = xkb::State::new(keymap);
        st.update_mask(mods, 0, 0, 0, 0, 0);
        for code in min.max(8)..=max {
            let Some(c) = char::from_u32(st.key_get_utf32(code.into())) else {
                continue;
            };
            let c = if c == '\r' { '\n' } else { c };
            if c == '\n' || c == '\t' || !c.is_control() {
                keys.entry(c).or_insert((code - 8, mods));
            }
        }
    }
    keys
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

impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Keymap { format, fd, size } = event {
            if format == WEnum::Value(wl_keyboard::KeymapFormat::XkbV1) {
                state.seat_keymap = Some((fd, size));
            }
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

    #[test]
    fn finds_us_layout_keys() {
        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let km = xkb::Keymap::new_from_names(&ctx, "", "", "us", "", None, xkb::KEYMAP_COMPILE_NO_FLAGS)
            .expect("us keymap");
        let keys = typeable_chars(&km);
        let shift = 1 << km.mod_get_index(xkb::MOD_NAME_SHIFT);
        assert_eq!(keys[&'a'], (30, 0)); // KEY_A
        assert_eq!(keys[&'A'], (30, shift));
        assert_eq!(keys[&'1'], (2, 0)); // main row, not keypad
        assert_eq!(keys[&'!'], (2, shift));
        assert_eq!(keys[&'\n'], (28, 0)); // KEY_ENTER
        assert!(!keys.contains_key(&'é'));
    }
}
