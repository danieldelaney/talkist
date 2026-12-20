// X11 paste: snapshots the clipboard, pastes via Ctrl+V (or Ctrl+Shift+V for
// terminals), and restores the previous clipboard contents.
use super::is_terminal_class;
use anyhow::Result;
use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use std::ffi::CStr;
use std::time::Duration;
use x11_dl::xlib::{XClassHint, Xlib};

/// Time given to the focused app to read our clipboard selection before
/// restoring the user's previous clipboard contents.
const CLIPBOARD_RESTORE_DELAY: Duration = Duration::from_millis(250);

enum SavedClipboard {
    Text(String),
    Image(arboard::ImageData<'static>),
    Empty,
}

fn save_clipboard(clip: &mut arboard::Clipboard) -> SavedClipboard {
    if let Ok(text) = clip.get_text() {
        return SavedClipboard::Text(text);
    }
    if let Ok(img) = clip.get_image() {
        return SavedClipboard::Image(img.to_owned_img());
    }
    SavedClipboard::Empty
}

fn restore_clipboard(clip: &mut arboard::Clipboard, saved: SavedClipboard) {
    match saved {
        SavedClipboard::Text(text) => {
            let _ = clip.set_text(text);
        }
        SavedClipboard::Image(img) => {
            let _ = clip.set_image(img);
        }
        SavedClipboard::Empty => {
            let _ = clip.clear();
        }
    }
}

fn focused_window_is_terminal() -> bool {
    let Ok(xlib) = Xlib::open() else {
        return false;
    };
    unsafe {
        let display = (xlib.XOpenDisplay)(std::ptr::null());
        if display.is_null() {
            return false;
        }
        let mut focus: std::os::raw::c_ulong = 0;
        let mut revert: std::os::raw::c_int = 0;
        (xlib.XGetInputFocus)(display, &mut focus, &mut revert);

        let mut win = focus;
        let mut found = false;
        while win > 1 {
            let mut hint = XClassHint {
                res_name: std::ptr::null_mut(),
                res_class: std::ptr::null_mut(),
            };
            if (xlib.XGetClassHint)(display, win, &mut hint) != 0 {
                if !hint.res_name.is_null() {
                    if let Ok(s) = CStr::from_ptr(hint.res_name).to_str() {
                        if is_terminal_class(s) {
                            found = true;
                        }
                    }
                    (xlib.XFree)(hint.res_name as *mut _);
                }
                if !hint.res_class.is_null() {
                    if let Ok(s) = CStr::from_ptr(hint.res_class).to_str() {
                        if is_terminal_class(s) {
                            found = true;
                        }
                    }
                    (xlib.XFree)(hint.res_class as *mut _);
                }
                break;
            }
            let mut root: std::os::raw::c_ulong = 0;
            let mut parent: std::os::raw::c_ulong = 0;
            let mut children: *mut std::os::raw::c_ulong = std::ptr::null_mut();
            let mut nchildren: std::os::raw::c_uint = 0;
            if (xlib.XQueryTree)(
                display,
                win,
                &mut root,
                &mut parent,
                &mut children,
                &mut nchildren,
            ) == 0
            {
                break;
            }
            if !children.is_null() {
                (xlib.XFree)(children as *mut _);
            }
            if parent == 0 || parent == root || parent == win {
                break;
            }
            win = parent;
        }

        (xlib.XCloseDisplay)(display);
        found
    }
}

pub fn paste(clip: &mut arboard::Clipboard, text: &str) -> Result<()> {
    let saved = save_clipboard(clip);
    let use_shift = focused_window_is_terminal();

    clip.set_text(text.to_string())?;
    let mut en = Enigo::new(&Settings::default())?;
    std::thread::sleep(Duration::from_millis(20));
    en.key(Key::Control, Direction::Press)?;
    if use_shift {
        en.key(Key::Shift, Direction::Press)?;
    }
    std::thread::sleep(Duration::from_millis(10));
    en.key(Key::Unicode('v'), Direction::Click)?;
    std::thread::sleep(Duration::from_millis(10));
    if use_shift {
        en.key(Key::Shift, Direction::Release)?;
    }
    en.key(Key::Control, Direction::Release)?;

    std::thread::sleep(CLIPBOARD_RESTORE_DELAY);
    if clip.get_text().ok().as_deref() == Some(text) {
        restore_clipboard(clip, saved);
    }
    Ok(())
}
