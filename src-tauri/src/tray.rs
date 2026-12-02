//! Single programmatic tray icon (with menu). Keep this as the *only* tray
//! source: the former `app.trayIcon` block in `tauri.conf.json` created a
//! second, menu-less tray icon, which showed up as a duplicate (blank) entry
//! in the Windows taskbar overflow.

use std::sync::Mutex;

use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_autostart::ManagerExt;

/// Setter for the "Show floating capsule" checkmark, registered by
/// [`setup_tray`] in type-erased form so capsule visibility changes that
/// happen outside the tray (e.g. closing the capsule window directly) can
/// still keep the menu state in sync through [`set_overlay_menu_checked`].
static OVERLAY_CHECK_SETTER: Mutex<Option<Box<dyn Fn(bool) + Send + Sync>>> = Mutex::new(None);

/// Setter for the tray menu labels, registered by [`setup_tray`] so the
/// renderer can re-localize the menu after it resolves the app language
/// (`commands::report_resolved_language`). The tray is built before any
/// WebView runs, so the labels start out in the default language and settle
/// once the renderer reports.
static TRAY_LABEL_SETTER: Mutex<Option<Box<dyn Fn(&str) + Send + Sync>>> = Mutex::new(None);

/// Tray menu wording per app language (`zh` / `en`; unknown falls back to en,
/// matching the renderer's `DEFAULT_LANGUAGE`).
struct TrayLabels {
    show: &'static str,
    settings: &'static str,
    autostart: &'static str,
    overlay_toggle: &'static str,
    quit: &'static str,
}

fn labels_for(language: &str) -> TrayLabels {
    if language.starts_with("zh") {
        TrayLabels {
            show: "打开芷若",
            settings: "设置",
            autostart: "开机自启",
            overlay_toggle: "显示悬浮胶囊",
            quit: "退出",
        }
    } else {
        TrayLabels {
            show: "Open Zhiruo",
            settings: "Settings",
            autostart: "Launch at login",
            overlay_toggle: "Show floating capsule",
            quit: "Quit",
        }
    }
}

/// Re-localize the tray menu in place (no rebuild, checkmarks untouched).
/// Called from `commands::report_resolved_language`.
pub fn set_menu_language(language: &str) {
    let setter = TRAY_LABEL_SETTER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(set) = setter.as_ref() {
        set(language);
    }
}

/// Keep the tray "Show floating capsule" checkmark in sync with the capsule's
/// persisted visibility (`commands::sync_overlay_visibility_flag`).
pub fn set_overlay_menu_checked(checked: bool) {
    let setter = OVERLAY_CHECK_SETTER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(set) = setter.as_ref() {
        set(checked);
    }
}

/// Toggle launch-at-login from the tray menu and refresh the checkmark from
/// the plugin's real state so the menu never drifts from the OS setting.
/// Pure Rust side: no renderer round-trip and therefore no capability
/// permission required. `enable()` composes the OS entry from the app path plus
/// the plugin's configured args, so every entry written from here already
/// carries the `--autostart` marker (`lib.rs`) and autostarts stay silent.
fn toggle_autostart<R: Runtime>(app: &AppHandle<R>, item: &CheckMenuItem<R>) {
    let autolaunch = app.autolaunch();
    let result = match autolaunch.is_enabled() {
        Ok(true) => autolaunch.disable(),
        Ok(false) => autolaunch.enable(),
        // Unknown current state: prefer enabling so the menu item and the OS
        // setting converge on a definite value.
        Err(e) => {
            log::warn!("autostart: failed to read current state: {e}");
            autolaunch.enable()
        }
    };
    match result {
        Ok(()) => {
            let enabled = autolaunch.is_enabled().unwrap_or(true);
            // Windows menus auto-toggle their checkmark on click, macOS does
            // not; always set it explicitly so both platforms stay in sync.
            let _ = item.set_checked(enabled);
        }
        Err(e) => log::error!("autostart: failed to update launch-at-login: {e}"),
    }
}

/// One-time self-heal for launch-at-login entries created **before** the
/// `--autostart` marker argument existed (`lib.rs` passes it to
/// `tauri_plugin_autostart::init`; `auto-launch`'s `enable()` composes the whole
/// `"{exe}" {args}` registry value, so re-enabling an already-enabled entry
/// rewrites the value in place - same hive, same value name, same state).
///
/// Called once from `setup`. Users updating from a pre-marker build have
/// autostart enabled but their entry carries no argument, so **the first
/// autostart after the update may still pop the main window once** (that login
/// reads the old entry - the app can only heal it when it next runs); after
/// this self-heal every following autostart is silent, permanently (every later
/// `enable()`, including the tray toggle, writes the marker from the plugin's
/// args).
///
/// `is_enabled()` only reports whether an entry exists, not what it contains,
/// so the rewrite runs unconditionally whenever autostart is enabled - writing
/// an already-correct value is idempotent. When autostart is disabled there is
/// nothing to heal, and we must never create an entry the user never asked for.
pub fn heal_autostart_entry<R: Runtime>(app: &AppHandle<R>) {
    let autolaunch = app.autolaunch();
    match autolaunch.is_enabled() {
        Ok(true) => {
            if let Err(e) = autolaunch.enable() {
                log::warn!(
                    "autostart: failed to rewrite launch-at-login entry with the --autostart marker: {e}"
                );
            }
        }
        Ok(false) => {} // nothing registered: nothing to heal
        Err(e) => log::warn!("autostart: failed to read current state for the entry self-heal: {e}"),
    }
}

pub fn setup_tray<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    // 初始语种：渲染层尚未上报时先按配置/状态猜一个（"system" 落到英文默认），
    // 上报落地后由 `set_menu_language` 就地改写，不重建菜单（勾选态不丢）。
    let initial_lang = app
        .try_state::<crate::state::AppState>()
        .map(|s| {
            let reported = s.language.lock().unwrap().clone();
            if reported.starts_with("zh") || reported.starts_with("en") {
                reported
            } else {
                s.config.load().app.language.clone()
            }
        })
        .unwrap_or_default();
    let labels = labels_for(&initial_lang);
    let show = MenuItem::with_id(app, "show", labels.show, true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let settings = MenuItem::with_id(app, "settings", labels.settings, true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let separator_top = PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?;
    // Checkable item; the initial state mirrors the persisted OS setting.
    let autostart_enabled = app.autolaunch().is_enabled().unwrap_or(false);
    let autostart = CheckMenuItem::with_id(
        app,
        "autostart",
        labels.autostart,
        true,
        autostart_enabled,
        None::<&str>,
    )
    .map_err(|e| e.to_string())?;
    // Kept alive by the menu-event closure so the toggle can update its
    // checkmark (TrayIcon has no `menu()` getter in this tauri version).
    let autostart_item = autostart.clone();
    // Checkable item for the always-on HUD capsule. Checked = visible; hiding
    // it never affects the PTT hotkey or the middle-click trigger. The state
    // lives in `app.overlayVisible` (config) so it survives restarts.
    let overlay_visible = app
        .try_state::<crate::state::AppState>()
        .map(|s| s.config.load().app.overlay_visible)
        .unwrap_or(true);
    let overlay_toggle = CheckMenuItem::with_id(
        app,
        "overlay-toggle",
        labels.overlay_toggle,
        true,
        overlay_visible,
        None::<&str>,
    )
    .map_err(|e| e.to_string())?;
    // Register the checkmark sync so visibility changes outside the tray
    // (e.g. closing the capsule window) keep this menu item in step.
    let overlay_toggle_sync = overlay_toggle.clone();
    *OVERLAY_CHECK_SETTER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Box::new(move |checked| {
        // Never fail silently: a stuck checkmark would make the tray entry
        // lie about the capsule state and is hard to diagnose otherwise.
        if let Err(e) = overlay_toggle_sync.set_checked(checked) {
            log::warn!("tray: floating-capsule checkmark sync failed: {e}");
        }
    }));
    let separator_bottom = PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?;
    let quit = MenuItem::with_id(app, "quit", labels.quit, true, None::<&str>)
        .map_err(|e| e.to_string())?;
    // Register the label re-localizer (renderer reports the resolved language
    // at startup / on change; texts update in place, checkmarks untouched).
    let show_sync = show.clone();
    let settings_sync = settings.clone();
    let autostart_sync = autostart.clone();
    let overlay_toggle_label_sync = overlay_toggle.clone();
    let quit_sync = quit.clone();
    *TRAY_LABEL_SETTER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Box::new(move |language| {
        let l = labels_for(language);
        // MenuItem 与 CheckMenuItem 类型不同，逐个 set_text（不强行并成数组）。
        if let Err(e) = show_sync.set_text(l.show) {
            log::warn!("tray: menu label update failed: {e}");
        }
        if let Err(e) = settings_sync.set_text(l.settings) {
            log::warn!("tray: menu label update failed: {e}");
        }
        if let Err(e) = autostart_sync.set_text(l.autostart) {
            log::warn!("tray: menu label update failed: {e}");
        }
        if let Err(e) = overlay_toggle_label_sync.set_text(l.overlay_toggle) {
            log::warn!("tray: menu label update failed: {e}");
        }
        if let Err(e) = quit_sync.set_text(l.quit) {
            log::warn!("tray: menu label update failed: {e}");
        }
    }));

    let menu = Menu::with_items(
        app,
        &[
            &show,
            &settings,
            &separator_top,
            &autostart,
            &overlay_toggle,
            &separator_bottom,
            &quit,
        ],
    )
    .map_err(|e| e.to_string())?;

    let icon = app
        .default_window_icon()
        .cloned()
        .ok_or_else(|| "Missing tray icon".to_string())?;

    TrayIconBuilder::with_id("main-tray")
        .icon(icon)
        .tooltip("芷若")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| match event.id.as_ref() {
            // Left-click and "Open Zhiruo" land on the main interface;
            // only the explicit "Settings" item opens the settings page.
            "show" => {
                crate::windowing::open_main_window(app, "/home");
            }
            "settings" => {
                crate::windowing::open_main_window(app, "/settings");
            }
            "autostart" => toggle_autostart(app, &autostart_item),
            "overlay-toggle" => {
                // Decide from the capsule's *actual* window visibility, never
                // from the persisted flag: the two can drift when another path
                // (e.g. closing the capsule window from the renderer) hides or
                // destroys it without writing the flag, and this entry must
                // always be able to bring the capsule back. The show/hide
                // helpers re-sync `app.overlayVisible` and the checkmark to
                // the state actually reached (Windows menus auto-toggle their
                // checkmark on click, macOS does not; setting it explicitly
                // keeps both in step).
                let visible = app
                    .get_webview_window(crate::windowing::OVERLAY_WINDOW_LABEL)
                    .and_then(|w| w.is_visible().ok())
                    .unwrap_or(false);
                if visible {
                    crate::commands::hide_overlay(app);
                } else {
                    crate::commands::show_overlay_forced(app);
                }
            }
            "quit" => {
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let app = tray.app_handle();
                // Rebuilds the main window if the delayed destroy reclaimed it.
                crate::windowing::open_main_window(app, "/home");
            }
        })
        .build(app)
        .map_err(|e| e.to_string())?;

    Ok(())
}
