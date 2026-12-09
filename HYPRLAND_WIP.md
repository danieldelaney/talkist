# Hyprland support — WIP handoff (delete before merging)

## What's on this branch
- `src-tauri/src/cli.rs` — `talkist start|stop|toggle|bind [KEY]|unbind|help`.
  Commands reach the running app over `$XDG_RUNTIME_DIR/talkist.sock`
  (flatpak: `$XDG_RUNTIME_DIR/app/com.talkist.app/`), handled before any
  GTK/Tauri init. `bind` writes `~/.config/hypr/talkist.lua` (or
  `talkist.conf` on pre-Lua Hyprland), appends `require("talkist")` /
  `source = …` to the main config once, then `hyprctl reload`.
- `src-tauri/src/wlr_input.rs` — text insertion when the RemoteDesktop portal
  is missing: zwp_input_method_v2 `commit_string` first (no key events, so
  user binds/layout can't interfere), zwp_virtual_keyboard_v1 typing with a
  per-transcript keymap as fallback, `wl-copy` last. Replaces wtype.
- `audio.rs`: `Cmd::Toggle`.

- Tray-less mode (`AppState.windowed`, no StatusNotifierWatcher at launch):
  the tray menu is shown as a window (`dist/menu.html`), built from the same
  `menu_entries()` list as the tray; clicks go through `handle_menu_action`.
  Closing hides it; running `talkist` again shows it; Quit quits.
- On Hyprland, "Start at login" writes `hl.on("hyprland.start", ...)` into
  talkist.lua (Hyprland ignores XDG autostart unless uwsm runs it), and the
  Hotkey row shows the key bound there. `talkist bind` refreshes the running
  app over the socket.

## Verified (nested Hyprland 0.57.2 and headless Sway)
- Input-method path into foot: Unicode intact.
- Virtual-keyboard path into GTK with text-input disabled: Unicode + Return.
- CLI ↔ socket round trip; `talkist bind` writes Lua, include added once,
  `hyprctl binds` shows press + release binds.
- SUPER+/ hold → `start`, release `/` first → `stop`.

## Findings
- **Hyprland 0.57 reads only `hyprland.lua`** — `hyprland.conf` is ignored
  entirely. Lua bind API: `hl.bind("SUPER + slash", hl.dsp.exec_cmd(cmd), { release = true })`.
- **Combo released modifier-first: Hyprland fires no release bind at all**
  (confirmed on a real keyboard, 0.57.2). `ignore_mods`, bare-key release,
  and Super_L / SUPER+Super_L release binds all stay silent. hyprctl exposes
  no modifier state to poll. Mitigation (done): press bind sends `toggle`, so
  one more tap ends the stuck recording and inserts the text.
- **XWayland ignores keymaps uploaded by a virtual keyboard** (tested with
  delays up to 1s): it reads keycodes with the seat layout, so the old
  private-keymap typing produced digits. Now the virtual keyboard types with
  the seat's own keymap (xkbcommon lookup of keycode + Shift/AltGr);
  only characters the layout lacks use a private keymap, and those are
  dropped in XWayland apps (é on a US layout). Verified: GTK under XWayland
  gets all ASCII; native GTK without text-input gets Unicode too.
- Debug builds have `talkist __type <text>` to exercise insertion directly.
- Bare `F9` and `\` binds work on a real session (nested failure was an
  artefact). Real-session dictation goes through the InputMethod path.
- Every CLI call prints `onnxruntime cpuid_info warning: Unknown CPU vendor`
  on Asahi (static init in the linked onnxruntime, before `main`).

## To test on a real Hyprland session
1. Build (podman image `localhost/talkist-builder` is per-user; rebuild it or
   use a local Rust toolchain): `cd src-tauri && cargo build`
2. Run `target/debug/talkist &` (quit any installed Talkist first).
3. `target/debug/talkist bind F9`, hold F9, speak, release.
4. `target/debug/talkist bind SUPER+/`, release SUPER before `/` — does
   recording stop?
5. Dictate into a terminal, Firefox/GTK app (input-method path), and an
   XWayland app (virtual-keyboard path).

## Open TODOs
- Menu window comes out ~287px tall whatever height is requested (empty
  space under Quit); find the minimum-size source.
- Hotkey row on Hyprland opens the settings window, which can't rebind yet.
- Silence/avoid the onnxruntime warning for CLI invocations.
- Docs: Linux install page section for Hyprland/Sway (binds, `exec-once`).
- Consider skipping the GlobalShortcuts portal on Hyprland (its
  ConfigureShortcuts is a no-op there).
