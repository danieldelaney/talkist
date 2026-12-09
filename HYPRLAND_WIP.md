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

## Verified (nested Hyprland 0.57.2 and headless Sway)
- Input-method path into foot: Unicode intact.
- Virtual-keyboard path into GTK with text-input disabled: Unicode + Return.
- CLI ↔ socket round trip; `talkist bind` writes Lua, include added once,
  `hyprctl binds` shows press + release binds.
- SUPER+/ hold → `start`, release `/` first → `stop`.

## Findings
- **Hyprland 0.57 reads only `hyprland.lua`** — `hyprland.conf` is ignored
  entirely. Lua bind API: `hl.bind("SUPER + slash", hl.dsp.exec_cmd(cmd), { release = true })`.
- **Bug: combo released modifier-first never fires the release bind** →
  recording stays on. `ignore_mods = true` on the release bind did not fix it
  in the nested test (test may have been confounded by a stuck virtual
  modifier). Needs a real keyboard.
- A bare `F9` bind did not fire from a virtual keyboard in the nested
  session, while SUPER+V and SUPER+/ did. Possibly a test artefact.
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
- Fix modifier-first release (or app-side safety: auto-stop on timeout;
  recommend single keys like F9 / Control_R).
- Silence/avoid the onnxruntime warning for CLI invocations.
- Docs: Linux install page section for Hyprland/Sway (binds, `exec-once`).
- Consider skipping the GlobalShortcuts portal on Hyprland (its
  ConfigureShortcuts is a no-op there).
