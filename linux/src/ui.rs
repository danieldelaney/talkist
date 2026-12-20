// Native GTK3 windows: first-run setup + tactile keycap hotkey picker, and the
// compact tray-less menu window for sessions without a StatusNotifier host.
//
// Styling uses GTK theme variables so Talkist follows the desktop's light or
// dark theme automatically with zero webview/browser overhead.
use crate::hotkey;
use crate::state::{App, MenuEntry, UiSnapshot};
use gdk::keys::constants as key;
use glib::Propagation;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

const CSS: &str = r#"
window.talkist-window {
    background-color: @theme_bg_color;
    color: @theme_fg_color;
}
.setup-card {
    padding: 9px 12px;
    border-radius: 8px;
    background-color: @theme_base_color;
    border: 1px solid @borders;
}
.setup-title {
    font-size: 12px;
    font-weight: 500;
}
.setup-sub {
    font-size: 10px;
    opacity: 0.65;
}
.ok-badge {
    font-size: 11px;
    color: #22c55e;
    font-weight: 600;
}
.warn-badge {
    font-size: 12px;
    color: #f59e0b;
    font-weight: 700;
}
.prompt-label {
    font-size: 12px;
    opacity: 0.7;
}
.hint-label {
    font-size: 11px;
    opacity: 0.65;
}
.hint-warn {
    font-size: 11px;
    color: #f59e0b;
}
button.keycap {
    min-width: 156px;
    min-height: 54px;
    padding: 8px 22px;
    border-radius: 10px;
    font-size: 20px;
    font-weight: 600;
    border: 1px solid @borders;
    box-shadow: 0 2px 4px alpha(black, 0.2);
}
button.keycap.capturing {
    border-color: @theme_selected_bg_color;
}
progressbar trough {
    min-height: 5px;
    border-radius: 999px;
}
progressbar progress {
    min-height: 5px;
    border-radius: 999px;
    background-color: #14b8a6;
}
.menu-list {
    padding: 6px 0;
}
button.menu-row {
    padding: 4px 14px;
    border: none;
    border-radius: 0;
    background: transparent;
    box-shadow: none;
    font-size: 13px;
}
button.menu-row:hover {
    background-color: alpha(@theme_fg_color, 0.08);
}
button.menu-row:disabled {
    opacity: 0.55;
}
"#;

struct SettingsWidgets {
    window: gtk::Window,
    setup_box: gtk::Box,
    hotkey_box: gtk::Box,

    model_card: gtk::Box,
    model_spinner: gtk::Spinner,
    model_warn: gtk::Label,
    model_label: gtk::Label,
    model_retry: gtk::Button,
    model_progress: gtk::ProgressBar,

    paste_card: gtk::Box,
    paste_icon: gtk::Label,
    paste_sub: gtk::Label,
    paste_allow: gtk::Button,
    paste_allowed: gtk::Label,

    keycap_btn: gtk::Button,
    hint_label: gtk::Label,
    capturing: Rc<Cell<bool>>,
    capture_hint: Rc<RefCell<Option<String>>>,
}

struct MenuWidgets {
    window: gtk::Window,
    container: gtk::Box,
}

struct UiShell {
    css_loaded: bool,
    settings: Option<SettingsWidgets>,
    menu: Option<MenuWidgets>,
}

thread_local! {
    static UI: RefCell<UiShell> = const {
        RefCell::new(UiShell {
            css_loaded: false,
            settings: None,
            menu: None,
        })
    };
}

fn ensure_css() {
    UI.with(|cell| {
        let mut ui = cell.borrow_mut();
        if ui.css_loaded {
            return;
        }
        let provider = gtk::CssProvider::new();
        if let Err(e) = provider.load_from_data(CSS.as_bytes()) {
            eprintln!("failed to load GTK CSS: {e}");
        }
        if let Some(screen) = gdk::Screen::default() {
            gtk::StyleContext::add_provider_for_screen(
                &screen,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        ui.css_loaded = true;
    });
}

fn build_settings(app: &Arc<App>) -> SettingsWidgets {
    ensure_css();

    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_title("Talkist");
    window.set_resizable(false);
    window.set_position(gtk::WindowPosition::Center);
    window.set_default_size(340, -1);
    window.set_size_request(340, -1);
    window.style_context().add_class("talkist-window");

    let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
    root.set_margin_top(20);
    root.set_margin_bottom(20);
    root.set_margin_start(20);
    root.set_margin_end(20);

    // ---- Setup view ----
    let setup_box = gtk::Box::new(gtk::Orientation::Vertical, 10);

    let model_card = gtk::Box::new(gtk::Orientation::Vertical, 7);
    model_card.style_context().add_class("setup-card");
    let model_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let model_spinner = gtk::Spinner::new();
    model_spinner.set_size_request(16, 16);
    let model_warn = gtk::Label::new(Some("!"));
    model_warn.style_context().add_class("warn-badge");
    model_warn.set_width_chars(2);
    let model_label = gtk::Label::new(Some("Downloading speech model…"));
    model_label.set_xalign(0.0);
    model_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    model_label.style_context().add_class("setup-title");
    let model_retry = gtk::Button::with_label("Retry");
    model_row.pack_start(&model_spinner, false, false, 0);
    model_row.pack_start(&model_warn, false, false, 0);
    model_row.pack_start(&model_label, true, true, 0);
    model_row.pack_end(&model_retry, false, false, 0);
    let model_progress = gtk::ProgressBar::new();
    model_card.pack_start(&model_row, false, false, 0);
    model_card.pack_start(&model_progress, false, false, 0);
    setup_box.pack_start(&model_card, false, false, 0);

    let paste_card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    paste_card.style_context().add_class("setup-card");
    let paste_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let paste_icon = gtk::Label::new(Some("○"));
    paste_icon.set_width_chars(2);
    let paste_copy = gtk::Box::new(gtk::Orientation::Vertical, 1);
    let paste_title = gtk::Label::new(Some("Paste permission"));
    paste_title.set_xalign(0.0);
    paste_title.style_context().add_class("setup-title");
    let paste_sub = gtk::Label::new(Some("One-time system approval"));
    paste_sub.set_xalign(0.0);
    paste_sub.style_context().add_class("setup-sub");
    paste_copy.pack_start(&paste_title, false, false, 0);
    paste_copy.pack_start(&paste_sub, false, false, 0);
    let paste_allow = gtk::Button::with_label("Allow");
    let paste_allowed = gtk::Label::new(Some("Allowed"));
    paste_allowed.style_context().add_class("setup-sub");
    paste_row.pack_start(&paste_icon, false, false, 0);
    paste_row.pack_start(&paste_copy, true, true, 0);
    paste_row.pack_end(&paste_allow, false, false, 0);
    paste_row.pack_end(&paste_allowed, false, false, 0);
    paste_card.pack_start(&paste_row, false, false, 0);
    setup_box.pack_start(&paste_card, false, false, 0);

    // ---- Hotkey view ----
    let hotkey_box = gtk::Box::new(gtk::Orientation::Vertical, 10);
    hotkey_box.set_halign(gtk::Align::Center);
    let prompt = gtk::Label::new(Some("Push-to-talk hotkey"));
    prompt.style_context().add_class("prompt-label");
    let keycap_btn = gtk::Button::with_label("F9");
    keycap_btn.style_context().add_class("keycap");
    keycap_btn.set_halign(gtk::Align::Center);
    let hint_label = gtk::Label::new(Some("Hold F9, then release to paste"));
    hint_label.style_context().add_class("hint-label");
    hotkey_box.pack_start(&prompt, false, false, 0);
    hotkey_box.pack_start(&keycap_btn, false, false, 0);
    hotkey_box.pack_start(&hint_label, false, false, 0);

    root.pack_start(&setup_box, false, false, 0);
    root.pack_start(&hotkey_box, false, false, 0);
    window.add(&root);

    let capturing = Rc::new(Cell::new(false));
    let capture_hint: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

    // Retry button
    {
        let app = app.clone();
        model_retry.connect_clicked(move |_| app.start_model_setup());
    }

    // Paste permission Allow button
    {
        let app = app.clone();
        paste_allow.connect_clicked(move |_| app.request_paste_permission());
    }

    // Keycap button toggles capture (or opens Wayland portal shortcut dialog)
    {
        let app = app.clone();
        let capturing = capturing.clone();
        let capture_hint = capture_hint.clone();
        keycap_btn.connect_clicked(move |_| {
            let snap = app.ui_snapshot();
            if snap.is_wayland && !snap.is_hyprland {
                app.configure_wayland_hotkey();
                return;
            }
            if snap.is_hyprland && snap.is_flatpak {
                *capture_hint.borrow_mut() =
                    Some("Run `talkist bind <key>` to set a Hyprland key".into());
                app.reconcile();
                return;
            }
            if capturing.get() {
                capturing.set(false);
                *capture_hint.borrow_mut() = None;
                app.cancel_hotkey_capture();
            } else if let Err(err) = app.begin_hotkey_capture() {
                *capture_hint.borrow_mut() = Some(err);
            } else {
                capturing.set(true);
                *capture_hint.borrow_mut() = None;
            }
            app.reconcile();
        });
    }

    // Keyboard capture handler
    {
        let app = app.clone();
        let capturing = capturing.clone();
        let capture_hint = capture_hint.clone();
        window.connect_key_press_event(move |_, ev| {
            if !capturing.get() {
                return Propagation::Proceed;
            }
            let keyval = ev.keyval();
            if keyval == key::Escape {
                capturing.set(false);
                *capture_hint.borrow_mut() = None;
                app.cancel_hotkey_capture();
                app.reconcile();
                return Propagation::Stop;
            }
            if hotkey::is_modifier_keyval(keyval) {
                return Propagation::Stop;
            }
            let Some(shortcut) = hotkey::shortcut_from_gdk(keyval, ev.state()) else {
                *capture_hint.borrow_mut() = Some("Key not supported".into());
                app.reconcile();
                return Propagation::Stop;
            };
            capturing.set(false);
            match app.set_hotkey(&shortcut) {
                Ok(()) => *capture_hint.borrow_mut() = None,
                Err(e) => *capture_hint.borrow_mut() = Some(e),
            }
            app.reconcile();
            Propagation::Stop
        });
    }

    // Cancel capture when window loses focus
    {
        let app = app.clone();
        let capturing = capturing.clone();
        let capture_hint = capture_hint.clone();
        window.connect_focus_out_event(move |_, _| {
            if capturing.replace(false) {
                *capture_hint.borrow_mut() = None;
                app.cancel_hotkey_capture();
                app.reconcile();
            }
            Propagation::Proceed
        });
    }

    // Hide instead of destroying on close
    {
        let app = app.clone();
        let capturing = capturing.clone();
        let capture_hint = capture_hint.clone();
        window.connect_delete_event(move |win, _| {
            if capturing.replace(false) {
                *capture_hint.borrow_mut() = None;
                app.cancel_hotkey_capture();
            }
            win.hide();
            Propagation::Stop
        });
    }

    SettingsWidgets {
        window,
        setup_box,
        hotkey_box,
        model_card,
        model_spinner,
        model_warn,
        model_label,
        model_retry,
        model_progress,
        paste_card,
        paste_icon,
        paste_sub,
        paste_allow,
        paste_allowed,
        keycap_btn,
        hint_label,
        capturing,
        capture_hint,
    }
}

fn render_settings(w: &SettingsWidgets, snap: &UiSnapshot) {
    // On non-Hyprland Wayland, the compositor owns shortcut config; close the
    // setup window as soon as first-run setup finishes.
    if snap.is_wayland && !snap.is_hyprland && snap.is_fully_ready {
        w.window.hide();
        return;
    }

    if !snap.is_fully_ready {
        w.hotkey_box.hide();
        w.setup_box.show();

        if snap.model_ready {
            w.model_card.hide();
        } else {
            w.model_card.show();
            if let Some(ref err) = snap.model_error {
                w.model_spinner.stop();
                w.model_spinner.hide();
                w.model_warn.show();
                w.model_label.set_text(err);
                w.model_label
                    .set_tooltip_text(snap.model_error_detail.as_deref());
                w.model_retry.show();
                w.model_progress.hide();
            } else {
                w.model_warn.hide();
                w.model_spinner.show();
                w.model_spinner.start();
                w.model_label.set_text(
                    snap.model_status
                        .as_deref()
                        .unwrap_or("Downloading speech model…"),
                );
                w.model_label.set_tooltip_text(None);
                w.model_retry.hide();
                if let Some(pct) = snap.model_progress {
                    w.model_progress.set_fraction(f64::from(pct) / 100.0);
                    w.model_progress.show();
                } else {
                    w.model_progress.hide();
                }
            }
        }

        if snap.needs_paste_permission {
            w.paste_card.show();
            let ctx = w.paste_icon.style_context();
            ctx.remove_class("ok-badge");
            ctx.remove_class("warn-badge");
            if snap.paste_ready {
                w.paste_icon.set_text("✓");
                ctx.add_class("ok-badge");
                w.paste_sub.hide();
                w.paste_allow.hide();
                w.paste_allowed.show();
            } else {
                w.paste_icon.set_text("○");
                ctx.add_class("warn-badge");
                w.paste_sub.show();
                w.paste_allow.show();
                w.paste_allowed.hide();
            }
        } else {
            w.paste_card.hide();
        }
    } else {
        w.setup_box.hide();
        w.hotkey_box.show();

        let capturing = w.capturing.get();
        let btn_ctx = w.keycap_btn.style_context();
        if capturing {
            btn_ctx.add_class("capturing");
            w.keycap_btn.set_label("Press key…");
        } else {
            btn_ctx.remove_class("capturing");
            w.keycap_btn.set_label(&snap.hotkey_display);
        }

        let hint_ctx = w.hint_label.style_context();
        hint_ctx.remove_class("hint-warn");
        hint_ctx.remove_class("hint-label");
        if let Some(ref err) = *w.capture_hint.borrow() {
            hint_ctx.add_class("hint-warn");
            w.hint_label.set_text(err);
        } else if capturing {
            hint_ctx.add_class("hint-label");
            w.hint_label.set_text("Esc to cancel");
        } else {
            hint_ctx.add_class("hint-label");
            if snap.hotkey_display.eq_ignore_ascii_case("not set") {
                w.hint_label.set_text("Click to choose a push-to-talk key");
            } else {
                w.hint_label
                    .set_text(&format!("Hold {}, then release to paste", snap.hotkey_display));
            }
        }
    }
}

fn build_menu_window() -> MenuWidgets {
    ensure_css();

    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_title("Talkist");
    window.set_resizable(false);
    window.set_position(gtk::WindowPosition::Center);
    window.set_size_request(240, -1);
    window.style_context().add_class("talkist-window");

    let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
    container.style_context().add_class("menu-list");
    window.add(&container);

    window.connect_delete_event(|win, _| {
        win.hide();
        Propagation::Stop
    });

    MenuWidgets { window, container }
}

fn render_menu_window(w: &MenuWidgets, app: &Arc<App>, entries: &[MenuEntry]) {
    for child in w.container.children() {
        w.container.remove(&child);
    }

    for entry in entries {
        if entry.id == "separator" {
            let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
            sep.set_margin_top(4);
            sep.set_margin_bottom(4);
            w.container.pack_start(&sep, false, false, 0);
            continue;
        }

        let btn = gtk::Button::new();
        btn.style_context().add_class("menu-row");
        btn.set_relief(gtk::ReliefStyle::None);
        btn.set_sensitive(entry.enabled);

        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let mark = match entry.checked {
            Some(true) => "✓",
            _ => " ",
        };
        let check_lbl = gtk::Label::new(Some(mark));
        check_lbl.set_width_chars(2);
        let text_lbl = gtk::Label::new(Some(&entry.label));
        text_lbl.set_xalign(0.0);
        text_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
        row.pack_start(&check_lbl, false, false, 0);
        row.pack_start(&text_lbl, true, true, 0);
        btn.add(&row);

        let id = entry.id;
        let app = app.clone();
        btn.connect_clicked(move |_| {
            app.handle_menu_action(id);
        });
        w.container.pack_start(&btn, false, false, 0);
    }

    w.container.show_all();
    // Shrink/grow cleanly to the exact natural height of the menu rows.
    w.window.resize(240, 1);
}

/// Show the native Settings / first-run setup window on the GTK main thread.
pub fn show_settings(app: &Arc<App>) {
    let snap = app.ui_snapshot();
    UI.with(|cell| {
        let mut ui = cell.borrow_mut();
        let w = ui.settings.get_or_insert_with(|| build_settings(app));
        w.window.show_all();
        render_settings(w, &snap);
        w.window.deiconify();
        w.window.present_with_time(gtk::current_event_time());
    });
}

/// Show the tray-less fallback menu window on the GTK main thread.
pub fn show_menu(app: &Arc<App>) {
    let entries = app.menu_entries();
    UI.with(|cell| {
        let mut ui = cell.borrow_mut();
        let w = ui.menu.get_or_insert_with(build_menu_window);
        render_menu_window(w, app, &entries);
        w.window.show_all();
        w.window.deiconify();
        w.window.present_with_time(gtk::current_event_time());
    });
}

/// Reconcile any open GTK windows with the latest state snapshot.
pub fn sync(app: &Arc<App>, snap: &UiSnapshot, entries: &[MenuEntry]) {
    UI.with(|cell| {
        let ui = cell.borrow();
        if let Some(ref w) = ui.settings {
            if w.window.is_visible() {
                render_settings(w, snap);
            }
        }
        if let Some(ref w) = ui.menu {
            if w.window.is_visible() {
                render_menu_window(w, app, entries);
            }
        }
    });
}
