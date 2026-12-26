//! Window lifecycle helpers shared across the app.
//!
//! Two concerns live here:
//!
//! 1. **Windows focus-frame hardening.** Windows 11 draws a 1px DWM border
//!    around an activated borderless window. The HUD overlay must never get one
//!    (`WS_EX_NOACTIVATE` + `DWMWA_BORDER_COLOR=NONE`), while the main and
//!    picker windows only lose the system border (`DWMWA_BORDER_COLOR=NONE`) and
//!    stay focusable. Because DWM redraws the accent focus border on every
//!    activation, the suppression is re-asserted from `lib.rs`'s `Focused`
//!    handler, not only at window creation. The overlay *additionally* has its native caption / sizing-frame
//!    window bits stripped (see [`strip_native_frame`]): tao builds every window
//!    with `WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX` and only
//!    hides them by collapsing the client area - a hidden trap that makes Windows
//!    paint a native titlebar (minimize / restore / close buttons + a frame line
//!    above the capsule) once any non-client area exists. The overlay also has
//!    its Windows 11 DWM system backdrop / rounded-corner base cleared
//!    ([`clear_dwm_window_backdrop`]) so DWM cannot composite an opaque
//!    rectangle behind the capsule. Every helper is idempotent so it can be
//!    re-applied on each show without side effects.
//!
//!    **The capsules must also be non-focusable** (`focusable: false` in
//!    `tauri.conf.json` + `.focusable(false)` in the rebuild builders + the
//!    `set_focusable(false)` assertion in [`harden_overlay_window`]). tao
//!    rewrites the whole `GWL_EXSTYLE` word from its own computed styles on any
//!    flag change - and `show()` is such a change - carrying `WS_EX_NOACTIVATE`
//!    only when the window is *not* focusable. A focusable capsule therefore
//!    loses `WS_EX_NOACTIVATE` right before tao's `ShowWindow(SW_SHOW)` and gets
//!    **activated**, which is the documented trigger of the WebView2 ghost
//!    titlebar (tauri#14764). Non-focusable keeps the bit in tao's own styles,
//!    so no show can activate a capsule.
//! 2. **Window hide-to-tray / delayed-destroy lifecycle.** Closing the main
//!    window hides it to the tray and arms a [`MAIN_DESTROY_DELAY`] timer that
//!    destroys the whole main WebView process to reclaim memory. Reopening
//!    (tray menu / settings hotkey / IPC) rebuilds it on demand through
//!    [`ensure_main_window`] with the same configuration. The picker / hub
//!    panels stay warm (kept alive via [`start_panel_keepalive`], rebuilt on
//!    demand through [`ensure_picker_window`] / [`ensure_hub_window`] if ever
//!    destroyed) to avoid cold-start show races.
//! 3. **HUD overlay rebuild.** The capsule window is normally only hidden and
//!    shown (`commands::overlay_show` / `hide_overlay`), but if it ever gets
//!    destroyed (a renderer close call, `core:window:allow-close`, before the
//!    CloseRequested handler existed) [`ensure_overlay_window`] rebuilds it
//!    from the same shape as the `overlay` entry in `tauri.conf.json`, so the
//!    tray "Show floating capsule" entry can always bring it back.
//! 4. **Session capsule rebuild.** The `session` window (the fixed
//!    bottom-center session capsule, decoupled from the draggable overlay in
//!    0.5.6) follows the same rule: [`ensure_session_window`] rebuilds it from
//!    the same shape as the `session` entry in `tauri.conf.json` if a close
//!    path ever really destroyed it, so a session start can always bring the
//!    capsule up. It gets the *same* Windows hardening as the overlay
//!    ([`harden_overlay_window`]): same geometry shape, same no-activate /
//!    no-frame / no-opaque-base requirements.
//! 5. **WebView2 transparent background.** Both capsules are `transparent: true`
//!    and the layer WebView2 paints *underneath* the page is white by default.
//!    Whenever the window's surface is re-established - the `show()` of a hidden
//!    capsule, or a bounds change such as the ghost-titlebar nudge - a white
//!    frame can be presented before the page content for that state exists.
//!    [`enable_transparent_webview_background`] removes that white source from
//!    process start (the documented cure for exactly this flicker).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use tauri::{AppHandle, Manager, WebviewWindow};

/// Label of the main (settings) window. A rebuilt window must keep this exact
/// label: `tauri.conf.json` and the renderer (`getCurrentWindow().label`) both
/// rely on it.
pub const MAIN_WINDOW_LABEL: &str = "main";

/// Label of the HUD overlay window.
pub const OVERLAY_WINDOW_LABEL: &str = "overlay";

/// Label of the session capsule window (fixed bottom-center session visuals,
/// decoupled from the draggable overlay capsule). Same rationale as
/// [`OVERLAY_WINDOW_LABEL`]: `tauri.conf.json` and the renderer
/// (`getCurrentWindow().label` → `App.tsx` routes it to `SessionHUD`) both
/// rely on this exact string.
pub const SESSION_WINDOW_LABEL: &str = "session";

/// Label of the selection-hub window (radial quick-action menu shown around
/// the resident capsule on right-click). Same rationale as
/// [`OVERLAY_WINDOW_LABEL`]: `tauri.conf.json` and the renderer
/// (`App.tsx` routes it to the hub panel) rely on this exact string.
pub const HUB_WINDOW_LABEL: &str = "hub";

/// Label of the quick-insert picker window (mouse side-button panel). Same
/// rationale as [`OVERLAY_WINDOW_LABEL`]: `tauri.conf.json` and the renderer
/// (`App.tsx` routes it to the picker panel) rely on this exact string.
pub const PICKER_WINDOW_LABEL: &str = "picker";

/// Label of the independent selection-result floating popup (translate / polish /
/// explain results and compact background-processing pill). Never auto-closes on
/// blur or outside click.
pub const RESULT_WINDOW_LABEL: &str = "result";

/// Label of the hidden background recorder window (audio capture). Same
/// rationale as [`OVERLAY_WINDOW_LABEL`]: `tauri.conf.json` and the renderer
/// (`App.tsx` routes it to `AudioRecorder`) rely on this exact string.
pub const BACKGROUND_WINDOW_LABEL: &str = "background";

/// How long a hidden main window survives before its WebView process is
/// destroyed to reclaim memory (the window itself already hid to the tray).
///
/// Config persistence is safe well within this budget: the frontend's only
/// delayed write is the 700ms debounced auto-save (`AUTO_SAVE_DELAY_MS` in
/// `src/pages/SettingsPage.tsx`), which flushes through the synchronous
/// `set_config` -> `ConfigStore::merge` path (file write goes through the
/// lock-held `save_unlocked`, whole call under `CONFIG_LOCK`) as soon as the
/// debounce elapses while the hidden window is still alive. There are no other
/// pending-save paths (every remaining write saves inline). Five minutes is far
/// beyond that, so the destroy can never drop a pending save.
pub const MAIN_DESTROY_DELAY: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// 面板（picker / hub）WebView 的保活间隔：隐藏面板每到这个间隔被空 eval
/// 「碰」一下。**0.19.8 起面板 WebView 不再空闲销毁**——面板窗口小、页面简单，
/// 常驻渲染进程约 30–50MB/个，省这点内存换来的却是销毁撞上 show 的冷启动竞态
/// （闪现即消失）。但隐藏的 WebView2 渲染进程仍会被**系统**空闲回收（几分钟，
/// 运行时自适应、无公开固定值），下次 show 页面冷启动重载、首发 `picker-update`
/// 被吞。定期 eval 让 renderer 保持活跃；即使已被回收，eval 也会触发重载，
/// 让页面在用户按侧键之前就 ready。
pub const PANEL_KEEPALIVE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2 * 60);

/// Generation counter for the delayed-destroy timer. Every
/// [`schedule_main_window_destroy`] records the generation its timer must still
/// observe when it fires; any newer schedule or reopen bumps the counter so
/// stale timers give up. This is what makes "hide -> reopen within 5 minutes"
/// safe: the old timer can never destroy the freshly reopened window.
static DESTROY_GENERATION: AtomicU64 = AtomicU64::new(0);

/// 面板 WebView 保活泵：每 [`PANEL_KEEPALIVE_INTERVAL`] 对**隐藏**的
/// picker / hub 窗口发一次空 `eval`（可见面板不打扰——正在用，本来就活跃）。
/// 启动时 [`lib.rs`] 起一次，进程生命周期常驻；面板窗口尚未创建时跳过。
pub fn start_panel_keepalive<R: tauri::Runtime>(app: &AppHandle<R>) {
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(PANEL_KEEPALIVE_INTERVAL).await;
            for label in [PICKER_WINDOW_LABEL, HUB_WINDOW_LABEL, RESULT_WINDOW_LABEL] {
                let Some(window) = handle.get_webview_window(label) else {
                    continue;
                };
                if !window.is_visible().unwrap_or(true) {
                    // 空 eval：renderer 活着=零成本心跳；已被系统回收=触发
                    // 重载，让页面趁隐藏期把冷启动走完。
                    let _ = window.eval("void 0");
                }
            }
        }
    });
}

/// Serializes main-window (re)creation so two overlapping opens can never
/// create two windows with the same label.
///
/// INVARIANT: [`ensure_main_window`] is only ever called from worker threads
/// ([`open_main_window`]'s dedicated thread or an `async` command), never from
/// the main thread. It blocks on window creation, and on Windows the main thread
/// must stay free to process the creation message (wry#583: creating a webview
/// window while blocking the main thread / inside a WebView2 callback
/// deadlocks). Holding this lock is then always safe: no main-thread code can
/// wait on it while a holder waits for the main thread.
static MAIN_CREATION_LOCK: Mutex<()> = Mutex::new(());

/// Serializes overlay-window (re)creation for the same reason and with the
/// same invariant as [`MAIN_CREATION_LOCK`]: [`ensure_overlay_window`] is only
/// ever called from worker threads (`commands::overlay_show`'s rebuild thread),
/// never from the main thread, because window creation blocks on the main
/// thread's creation message (wry#583).
static OVERLAY_CREATION_LOCK: Mutex<()> = Mutex::new(());

/// Serializes session-window (re)creation, same invariant as
/// [`OVERLAY_CREATION_LOCK`]: [`ensure_session_window`] is only ever called
/// from worker threads (`commands::session_show`'s rebuild thread), never from
/// the main thread.
static SESSION_CREATION_LOCK: Mutex<()> = Mutex::new(());

/// Serializes hub-window (re)creation, same invariant as
/// [`OVERLAY_CREATION_LOCK`]: [`ensure_hub_window`] is only ever called from
/// async/worker contexts (`hub::open_hub`), never from the main thread.
static HUB_CREATION_LOCK: Mutex<()> = Mutex::new(());

/// Serializes picker-window (re)creation, same invariant as
/// [`OVERLAY_CREATION_LOCK`]: [`ensure_picker_window`] is only ever called
/// from async/worker contexts (`picker::open_picker` via the mouse hook's
/// serial worker), never from the main thread.
static PICKER_CREATION_LOCK: Mutex<()> = Mutex::new(());

/// Serializes result-popup window (re)creation, same invariant as
/// [`OVERLAY_CREATION_LOCK`]: [`ensure_result_window`] is only ever called
/// from async/worker contexts, never from the main thread.
static RESULT_CREATION_LOCK: Mutex<()> = Mutex::new(());

/// 每个 WebView2 实例的默认右键菜单是否已关闭（WebView2 初始化异步，窗口刚建时可能
/// 尚未就绪；关闭成功即置 true，重建窗口时重置）。
static MAIN_CONTEXT_MENU_DISABLED: AtomicBool = AtomicBool::new(false);
static OVERLAY_CONTEXT_MENU_DISABLED: AtomicBool = AtomicBool::new(false);
static SESSION_CONTEXT_MENU_DISABLED: AtomicBool = AtomicBool::new(false);
static HUB_CONTEXT_MENU_DISABLED: AtomicBool = AtomicBool::new(false);
static PICKER_CONTEXT_MENU_DISABLED: AtomicBool = AtomicBool::new(false);
static RESULT_CONTEXT_MENU_DISABLED: AtomicBool = AtomicBool::new(false);
static BACKGROUND_CONTEXT_MENU_DISABLED: AtomicBool = AtomicBool::new(false);
static MAIN_CONTEXT_MENU_RETRYING: AtomicBool = AtomicBool::new(false);

/// 面板/结果窗的浏览器快捷键与默认右键菜单是否已硬化完成（避免每次 show 重复走同步屏障或 Reload）。
static PICKER_WEBVIEW_HARDENED: AtomicBool = AtomicBool::new(false);
static RESULT_WEBVIEW_HARDENED: AtomicBool = AtomicBool::new(false);

fn context_menu_flag(label: &str) -> Option<&'static AtomicBool> {
    match label {
        MAIN_WINDOW_LABEL => Some(&MAIN_CONTEXT_MENU_DISABLED),
        OVERLAY_WINDOW_LABEL => Some(&OVERLAY_CONTEXT_MENU_DISABLED),
        SESSION_WINDOW_LABEL => Some(&SESSION_CONTEXT_MENU_DISABLED),
        HUB_WINDOW_LABEL => Some(&HUB_CONTEXT_MENU_DISABLED),
        PICKER_WINDOW_LABEL => Some(&PICKER_CONTEXT_MENU_DISABLED),
        RESULT_WINDOW_LABEL => Some(&RESULT_CONTEXT_MENU_DISABLED),
        BACKGROUND_WINDOW_LABEL => Some(&BACKGROUND_CONTEXT_MENU_DISABLED),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Window-operation tracing
// ---------------------------------------------------------------------------

/// Append one line to the app's `voice-key.log` - the same sink the renderer
/// writes through `commands::log`.
///
/// Why not `log::info!` / `log::debug!`: the Rust `log` crate feeds
/// `env_logger`'s **stderr** sink, which is *not* the file we receive from a
/// user. `voice-key.log` is appended by the renderer's `log` command
/// (`commands::log` opens the file and writes the line itself). Window-operation
/// traces are only useful if they land in that file, so they go through this
/// helper instead of a `log` macro.
///
/// **Gated: `VOICEKEY_TRACE=1` enables the file writes, default is silent.**
/// Normal runs only keep WARN/ERROR output (`env_logger`'s `warn` default
/// filter set in `lib.rs`); this helper then touches nothing at all. When
/// diagnosing a white-flash / ghost-bar / focus report, set `VOICEKEY_TRACE=1`
/// and reproduce: the `[win]` lines (session start entry, overlay/session show
/// chains, hidden-state ghost nudges, focus changes, session hide park
/// position) land in `voice-key.log` again with no transcript text and no
/// credentials. The function and every call site stay in place for exactly
/// that - do not remove them.
pub fn trace(message: &str) {
    // Cheap early-out so the per-focus-change call sites cost an env lookup and
    // nothing else when tracing is off.
    if std::env::var("VOICEKEY_TRACE").ok().as_deref() != Some("1") {
        return;
    }
    use std::io::Write;
    let path = crate::config::log_dir().join("voice-key.log");
    let line = format!(
        "{} [win] {message}\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f")
    );
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = file.write_all(line.as_bytes());
    }
}

// ---------------------------------------------------------------------------
// Windows focus-frame hardening
// ---------------------------------------------------------------------------

/// Ask DWM to suppress its window border entirely (Windows 11 build 22000+;
/// silently ignored on older systems). Idempotent: safe to call as often as we
/// like. Only the *system* border is suppressed; the app's own CSS keeps
/// rendering as usual.
///
/// **Must be re-asserted on every activation.** MSDN is explicit that the app
/// "is responsible for changing the border color according to state changes,
/// such as a change in window activation": Windows 11 redraws the accent-color
/// focus border the moment a window is activated, so the setup-time pass alone
/// does not survive the first focus. That is exactly the reported defect - a
/// blue focus ring appears on the main window the moment it gains focus - the
/// attribute was set at creation but never re-asserted. The `Focused` hook in
/// `lib.rs` re-runs the matching hardening pass on every focus change; keep it.
#[cfg(target_os = "windows")]
fn suppress_focus_frame<R: tauri::Runtime>(window: &WebviewWindow<R>) {
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE,
    };

    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    // Tauri hands back the `windows` crate's `HWND` tuple struct; unwrap it to
    // the raw pointer that `windows-sys` expects.
    let hwnd_ptr = hwnd.0;
    unsafe {
        // `DWMWA_COLOR_NONE` (= 0xFFFF_FFFE, "no border color at all", see
        // MSDN DWMWINDOWATTRIBUTE) IS exported by windows-sys 0.59
        // (`Win32::Graphics::Dwm::DWMWA_COLOR_NONE`), so use the real constant.
        // REGRESSION WARNING: a hand-rolled literal of 0x0100_0000 was used
        // here once; DWM interpreted it as a COLORREF and painted the border
        // near-black instead of removing it, silently defeating the fix.
        // (`DWMWA_COLOR_DEFAULT` = 0xFFFF_FFFF would *reset* to the system
        // accent color, i.e. put the blue border back - do not use it here.)
        let hr = DwmSetWindowAttribute(
            hwnd_ptr,
            DWMWA_BORDER_COLOR as _,
            &DWMWA_COLOR_NONE as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        if hr < 0 {
            // Older Windows (< build 22000) rejects this attribute; nothing to
            // do there, but log it so a failed suppression is never invisible.
            log::warn!("DWMWA_BORDER_COLOR (none) not applied (HRESULT {hr:#010x})");
        }
    }
}

/// Make the window incapable of becoming the foreground/active window, so the
/// DWM focus frame is never drawn around it. Idempotent.
///
/// Why this is needed: the `focus: false` window option only affects the
/// *initial* show (`SW_SHOWNOACTIVATE`); every later `WebviewWindow::show()`
/// maps to `ShowWindow(SW_SHOW)`, which activates the window, and Windows 11
/// draws its 1px focus border around an activated borderless window. With
/// `WS_EX_NOACTIVATE` the window never activates, so no frame ever appears.
/// Mouse input (the HUD's cancel button) is unaffected.
#[cfg(target_os = "windows")]
fn prevent_activation<R: tauri::Runtime>(window: &WebviewWindow<R>) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_NOACTIVATE,
    };

    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    let hwnd_ptr = hwnd.0;
    unsafe {
        let ex_style = GetWindowLongPtrW(hwnd_ptr, GWL_EXSTYLE);
        SetWindowLongPtrW(hwnd_ptr, GWL_EXSTYLE, ex_style | WS_EX_NOACTIVATE as isize);
    }
}

/// Remove the native caption / sizing-frame bits from the overlay window.
///
/// Why this exists: tao builds *every* window - decorated or not - with
/// `WS_CAPTION | WS_SYSMENU` plus `WS_MINIMIZEBOX | WS_MAXIMIZEBOX`
/// (minimizable / maximizable default to `true`; only `WS_SIZEBOX` follows
/// `resizable`), then relies on its `WM_NCCALCSIZE` handler collapsing the client
/// area to the whole window to keep them hidden. That only holds while the window
/// has **no** non-client area. tao's own `calculate_insets_for_dpi` carries the
/// warning verbatim: "if there is any nonclient area, Windows will draw a full
/// native titlebar outside the client area" - and that titlebar carries exactly
/// the minimize / restore / close buttons, plus the frame line above the client
/// area, that the transparent capsule must never show.
///
/// The default `shadow: true` is what creates that non-client area on Windows
/// (tao's `MARKER_UNDECORATED_SHADOW` path reserves frame-thickness insets around
/// the client area). The `overlay` entry disables it via `"shadow": false`, but
/// the caption bits are stripped here anyway so that *no* tao / DWM path can ever
/// paint a native titlebar on the capsule. Idempotent: it early-returns once the
/// bits are gone, so the per-show hardening pass stays free.
///
/// `SWP_FRAMECHANGED` is required to commit the change: without it Windows keeps
/// the cached (decorated) non-client area and keeps painting the frame.
#[cfg(target_os = "windows")]
fn strip_native_frame<R: tauri::Runtime>(window: &WebviewWindow<R>) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_STYLE, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_CAPTION, WS_MAXIMIZEBOX,
        WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
    };

    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    let hwnd_ptr = hwnd.0;

    // The caption, the system menu it renders from, and the sizing-frame bits
    // that give a borderless window a native silhouette.
    const NATIVE_FRAME: u32 =
        WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;

    unsafe {
        let style = GetWindowLongPtrW(hwnd_ptr, GWL_STYLE) as u32;
        let stripped = style & !NATIVE_FRAME;
        if stripped == style {
            return; // already clean: nothing to commit
        }
        SetWindowLongPtrW(hwnd_ptr, GWL_STYLE, stripped as isize);
        // Dropping the style bits alone is not enough: ask Windows to recompute
        // the non-client area and repaint the frame so the caption disappears now.
        SetWindowPos(
            hwnd_ptr,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// Remove every opaque *base* DWM can paint behind the capsule window.
///
/// Why this exists: the capsule must show nothing but its own WebView2 content,
/// yet on Windows 11 the frame-stripping above only removes the native
/// *non-client* frame. DWM still owns three independent, opaque-capable layers
/// that are **not** part of the non-client area and are therefore invisible to
/// `strip_native_frame`:
///
/// 1. `DWMWA_SYSTEMBACKDROP_TYPE` defaults to `DWMSBT_AUTO` (0) on Windows 11.
///    `AUTO` lets DWM pick a system backdrop for the window, and for the
///    borderless, always-on-top, `WS_POPUP` capsule it can resolve to a
///    translucent Acrylic surface (`DWMSBT_TRANSIENTWINDOW`). An Acrylic
///    backdrop is *sampled from what is composited underneath*, so it is the
///    one DWM layer whose appearance depends on the window behind the capsule -
///    exactly the reported signature: the capsule is clean over the desktop /
///    other apps but paints a white/gray rectangle **only while it floats over
///    our own (light) main window**. Forcing `DWMSBT_NONE` removes it.
/// 2. `DWMWA_WINDOW_CORNER_PREFERENCE` defaults to rounding the top corners on
///    Windows 11. Rounding clips DWM's base surface into view as a rounded
///    rectangle wherever the capsule is not, so it is pinned to `DONOTROUND`.
/// 3. `DWMWA_NCRENDERING_POLICY` is disabled so DWM never falls back to
///    rendering a non-client (opaque) base for the window.
///
/// Windows 11 22H2+ honors these attributes and silently ignores them on older
/// systems, so the call is safe everywhere. Idempotent: safe on every hardening
/// pass. Requires only the already-enabled `Win32_Graphics_Dwm` feature (the
/// `DWM_BLURBEHIND`/region APIs - which *would* need `Win32_Graphics_Gdi` and
/// cannot be re-asserted here - are deliberately not used; see the module
/// README for the follow-up option).
#[cfg(target_os = "windows")]
fn clear_dwm_window_backdrop<R: tauri::Runtime>(window: &WebviewWindow<R>) {
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMNCRP_DISABLED, DWMSBT_NONE, DWMWA_NCRENDERING_POLICY,
        DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_TRANSITIONS_FORCEDISABLED,
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    };

    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    let hwnd_ptr = hwnd.0;
    // Every attribute below is a 32-bit integer value read by DWM from the
    // buffer; pass a pointer to a local of the attribute's own type (all are
    // i32-backed `DWMWINDOWATTRIBUTE` payloads) with its real size.
    let attr_size = std::mem::size_of::<u32>() as u32;
    unsafe {
        // Each attribute returns an `HRESULT` (`windows_sys::core::HRESULT` =
        // i32): 0 (S_OK) on success, negative on failure. Older Windows builds
        // silently reject the newer attributes (e.g. `DWMWA_SYSTEMBACKDROP_TYPE`
        // needs Win11 22H2+), so check the return and warn instead of assuming
        // success - a `let _ =` here hides exactly the case where an opaque base
        // survives and the capsule paints a rectangle again.

        // No DWM non-client rendering: no opaque base fill for the window.
        let nc_policy = DWMNCRP_DISABLED;
        let hr = DwmSetWindowAttribute(
            hwnd_ptr,
            DWMWA_NCRENDERING_POLICY as _,
            &nc_policy as *const _ as *const _,
            attr_size,
        );
        if hr < 0 {
            log::warn!("DWMWA_NCRENDERING_POLICY not applied (HRESULT {hr:#010x})");
        }

        // Never round the capsule: rounding would clip an opaque base into a
        // visible rounded rectangle around the capsule's transparent corners.
        let corner = DWMWCP_DONOTROUND;
        let hr = DwmSetWindowAttribute(
            hwnd_ptr,
            DWMWA_WINDOW_CORNER_PREFERENCE as _,
            &corner as *const _ as *const _,
            attr_size,
        );
        if hr < 0 {
            log::warn!("DWMWA_WINDOW_CORNER_PREFERENCE not applied (HRESULT {hr:#010x})");
        }

        // Force the system backdrop off (Mica / Acrylic / Tabbed). This is the
        // attribute that removes the sibling-window-dependent white/gray base.
        let backdrop = DWMSBT_NONE;
        let hr = DwmSetWindowAttribute(
            hwnd_ptr,
            DWMWA_SYSTEMBACKDROP_TYPE as _,
            &backdrop as *const _ as *const _,
            attr_size,
        );
        if hr < 0 {
            log::warn!("DWMWA_SYSTEMBACKDROP_TYPE not applied (HRESULT {hr:#010x})");
        }

        // Disable DWM's native show/hide window transition so the picker does
        // not stack Windows' abrupt popup pop on top of our own CSS/WAAPI
        // fade-in / fade-out transitions.
        let disable_transitions: u32 = 1;
        let hr = DwmSetWindowAttribute(
            hwnd_ptr,
            DWMWA_TRANSITIONS_FORCEDISABLED as _,
            &disable_transitions as *const _ as *const _,
            attr_size,
        );
        if hr < 0 {
            log::warn!("DWMWA_TRANSITIONS_FORCEDISABLED not applied (HRESULT {hr:#010x})");
        }
    }
}

/// Stale-bar mitigation for the WebView2 144.x "ghost titlebar" regression
/// ([tauri#14764], upstream [WebView2Feedback#5492]) - **hidden-state only**.
///
/// **INVARIANT (0.5.9): call this ONLY while the window is hidden.** The nudge is
/// a 1px bounds change, and a bounds change on a *visible* transparent window
/// makes WebView2 present a white frame (WebView2Feedback#5607) - that was our
/// "点击瞬间白条/白闪" bug, whose source was the `Focused`-path sweep that
/// resized both visible capsules on every focus event (`clear_capsule_ghost_titlebars`,
/// removed in 0.5.9). While the window is hidden the same repaint is simply
/// invisible, so the mitigation costs nothing.
///
/// Why it still exists at all: on WebView2 144.x a *third*, independent layer
/// could show a light bar carrying the page `<title>` above the capsule (not a
/// window style - `GWL_STYLE` reports `WS_CAPTION` absent while the bar is
/// painted), and the one reliable cure reported upstream is a **resize**. Edge
/// **146 fixed that regression upstream** (the field machine now runs 155, where
/// the bar no longer exists), so on a patched runtime this is a cheap no-op kept
/// only for users still on an unpatched 144.x runtime. It is deliberately
/// **not** on the focus path any more: `WS_EX_NOACTIVATE` + `focusable:false`
/// stop *activation*, but they do not stop WebView2's child window from taking
/// focus and tao from emitting `Focused` - so a focus-path nudge fires on every
/// focus event (the field log showed 7 visible-window bounds changes in 10s) and
/// each one is a white-frame opportunity.
///
/// The re-entrancy guard is essential: the nudge fires `Resized`, and any
/// `Resized` handler that itself nudged would loop forever (an upstream
/// workaround regressed the window off-screen that way). This runs at most once
/// at a time and is never called from a `Resized` handler.
///
/// [tauri#14764]: https://github.com/tauri-apps/tauri/issues/14764
/// [WebView2Feedback#5492]: https://github.com/MicrosoftEdge/WebView2Feedback/issues/5492
#[cfg(target_os = "windows")]
pub fn clear_webview_ghost_titlebar<R: tauri::Runtime>(window: &WebviewWindow<R>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static NUDGING: AtomicBool = AtomicBool::new(false);
    if NUDGING.swap(true, Ordering::SeqCst) {
        return; // a nudge is already in flight (its Resized echo is ignored)
    }
    if let Ok(size) = window.inner_size() {
        trace(&format!(
            "ghost-nudge label={} size={}x{}",
            window.label(),
            size.width,
            size.height
        ));
        let _ = window.set_size(tauri::PhysicalSize::new(size.width, size.height + 1));
        let _ = window.set_size(tauri::PhysicalSize::new(size.width, size.height));
    }
    NUDGING.store(false, Ordering::SeqCst);
}

/// Full hardening for the HUD overlay: it must never activate, never draw the
/// system focus frame, never show a native caption / frame (the three
/// minimize / restore / close buttons plus the window border), and never let
/// DWM paint an opaque system backdrop / rounded base behind it. Idempotent;
/// call before *and* after every show so a missed setup pass or a style reset
/// can never leave a visible frame or an opaque rectangle.
///
/// **0.5.8: the window is also asserted non-focusable, and that is the root fix
/// for the residual "white titlebar with 芷若" flash on click.** `prevent_activation`
/// below sets `WS_EX_NOACTIVATE` with `SetWindowLongPtrW`, but tao *rewrites the
/// whole style word* on any flag change: `WebviewWindow::show()` ->
/// `tao::WindowState::set_window_flags(VISIBLE)` -> `apply_diff`, which calls
/// `SetWindowLongW(GWL_EXSTYLE, to_window_styles().1)` and only *then*
/// `ShowWindow(SW_SHOW)`. tao's computed styles carry `WS_EX_NOACTIVATE` **only
/// when the window is not focusable** (`if !flags.contains(FOCUSABLE)`), and
/// tauri's `focusable` defaults to `true` - so the ex-style write **wiped our
/// `WS_EX_NOACTIVATE` and `ShowWindow(SW_SHOW)` was then free to activate the
/// capsule**. Activation is exactly the documented trigger of the WebView2 ghost
/// titlebar (tauri#14764: "drag or focus change"), whose text is the page
/// `<title>` - the white bar with 芷若 the user sees at the moment of the click
/// (that is the only moment a capsule is shown). 0.5.6 masked it with a
/// post-`show()` clearing nudge (the same nudge that produced the 0.5.7 white
/// *background* frame); 0.5.7 moved that nudge before the show, so the bar it
/// used to clear became visible again.
///
/// `set_focusable(false)` makes tao's own style computation keep
/// `WS_EX_NOACTIVATE` forever, so no `show()` can activate the capsule, so the
/// ghost is never triggered - no post-`show()` geometry change is needed (and
/// 0.5.7's white-flash fix stays intact). It is also the *correct* declaration
/// of what these capsules are: they are `WS_EX_NOACTIVATE` by design, they have
/// no keyboard interaction (mouse input is unaffected), and this closes the
/// latent focus-stealing bug where a session start could pull the foreground
/// away from the app the user is dictating into. The `focusable: false` entry in
/// `tauri.conf.json` (and `.focusable(false)` in the two rebuild builders) is
/// the declarative half; this assertion is the belt-and-braces that keeps the
/// invariant no matter how the window was created.
#[cfg(target_os = "windows")]
fn harden_window_frame<R: tauri::Runtime>(window: &WebviewWindow<R>) {
    suppress_focus_frame(window);
    strip_native_frame(window);
    clear_dwm_window_backdrop(window);
}

#[cfg(target_os = "windows")]
pub fn harden_overlay_window<R: tauri::Runtime>(window: &WebviewWindow<R>) {
    // Idempotent: a no-op once tao's FOCUSABLE flag is already false.
    let _ = window.set_focusable(false);
    prevent_activation(window);
    harden_window_frame(window);
    let _ = disable_context_menu_once(window);
}

#[cfg(target_os = "windows")]
pub fn harden_picker_frame<R: tauri::Runtime>(window: &WebviewWindow<R>) {
    suppress_focus_frame(window);
}

#[cfg(target_os = "windows")]
pub fn harden_result_frame<R: tauri::Runtime>(window: &WebviewWindow<R>) {
    suppress_focus_frame(window);
    strip_native_frame(window);
    clear_dwm_window_backdrop(window);
}

#[cfg(target_os = "windows")]
pub(crate) fn window_hwnd<R: tauri::Runtime>(window: &WebviewWindow<R>) -> isize {
    window.hwnd().map(|h| h.0 as isize).unwrap_or(0)
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn window_hwnd<R: tauri::Runtime>(_window: &WebviewWindow<R>) -> isize {
    0
}

/// Main-window hardening: strip the DWM focus frame and suppress WebView2's
/// default browser context menu (`返回 / 刷新 / 另存为 / 打印 / 检查`), while
/// staying focusable and interactive (`WS_EX_NOACTIVATE` is deliberately *not*
/// applied here). Idempotent; applied on creation and on every open path.
#[cfg(target_os = "windows")]
pub fn harden_main_window<R: tauri::Runtime>(window: &WebviewWindow<R>) {
    suppress_focus_frame(window);
    let _ = disable_context_menu_once(window);
}

#[cfg(not(target_os = "windows"))]
pub fn harden_overlay_window<R: tauri::Runtime>(_window: &WebviewWindow<R>) {}

#[cfg(not(target_os = "windows"))]
pub fn harden_main_window<R: tauri::Runtime>(_window: &WebviewWindow<R>) {}

/// [`disable_webview_browser_shortcuts`] / [`harden_picker_window`] 的结果。
/// WebView2 的初始化是异步的——窗口刚建好就加固大概率拿不到 `CoreWebView2`，
/// 调用方（[`harden_app_windows`]）据此在窗口仍隐藏时延迟重试；show 路径则
/// 无需重试（面板可见期间 WebView2 必然已就绪）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HardenOutcome {
    /// 已关过，或本次翻转完成且没触发 Reload（设置即刻生效）。
    Applied,
    /// 本次翻转并触发了 Reload，且已等导航落地（见
    /// [`disable_webview_browser_shortcuts`] 的同步说明）。
    AppliedAfterReload,
    /// WebView2 尚未就绪（窗口刚建 / controller 还没起来）：稍后重试即可。
    NotReady,
    /// 不可恢复（旧 WebView2 运行时 / COM 调用失败）：浏览器快捷键关不掉。
    Failed,
}

/// Picker hardening: 视觉边框 / DWM 过渡抑制（与胶囊共享），外加关掉 WebView2
/// 浏览器快捷键——面板自带搜索，绝不能让 WebView 的查找栏抢 Ctrl+F。
///
/// 0.23.8 及以前曾直接复用 [`harden_overlay_window`]，误给 `picker` 设了
/// `set_focusable(false)` + `WS_EX_NOACTIVATE`，与面板键盘导航所需的可聚焦
/// 语义矛盾，并在 Windows 下扰乱窗口激活与还焦；现保持 `focusable(true)`。
pub fn harden_picker_window<R: tauri::Runtime>(window: &WebviewWindow<R>) -> HardenOutcome {
    #[cfg(target_os = "windows")]
    {
        let _ = window.set_focusable(true);
        harden_window_frame(window);
    }
    let outcome = disable_webview_browser_shortcuts(window);
    if matches!(
        outcome,
        HardenOutcome::Applied | HardenOutcome::AppliedAfterReload
    ) {
        PICKER_WEBVIEW_HARDENED.store(true, Ordering::Release);
    }
    outcome
}

/// Result floating popup hardening: focusable (`focusable(true)`, no
/// `WS_EX_NOACTIVATE`) so the user can select text, press `Ctrl+C`, scroll and
/// drag the header, while stripping native frame, DWM opaque backdrop and Win11
/// blue focus border, and disabling browser accelerator keys (`F12`/`Ctrl+F`).
pub fn harden_result_window<R: tauri::Runtime>(window: &WebviewWindow<R>) -> HardenOutcome {
    #[cfg(target_os = "windows")]
    {
        let _ = window.set_focusable(true);
        harden_window_frame(window);
    }
    let outcome = disable_webview_browser_shortcuts(window);
    if matches!(
        outcome,
        HardenOutcome::Applied | HardenOutcome::AppliedAfterReload
    ) {
        RESULT_WEBVIEW_HARDENED.store(true, Ordering::Release);
    }
    outcome
}

/// Non-Windows stub: the WebView2 stale-bar mitigation is Windows-only, so
/// there is nothing to do elsewhere.
#[cfg(not(target_os = "windows"))]
pub fn clear_webview_ghost_titlebar<R: tauri::Runtime>(_window: &WebviewWindow<R>) {}

#[cfg(not(target_os = "windows"))]
pub fn harden_picker_frame<R: tauri::Runtime>(_window: &WebviewWindow<R>) {}

#[cfg(not(target_os = "windows"))]
pub fn harden_result_frame<R: tauri::Runtime>(_window: &WebviewWindow<R>) {}

/// 关闭 WebView2 自带的浏览器级快捷键与缩放（快速插入面板用）。
///
/// Why this exists: WebView2 把 Ctrl+F 查找栏、Ctrl+P 打印、F5/Ctrl+R 刷新、
/// F12 开发者工具、Ctrl+± 缩放当作**浏览器**功能处理，页面层 `preventDefault`
/// 拦不住。剪贴板弹窗是固定尺寸的工具面板，自带搜索框——WebView 的查找栏
/// 既抢快捷键又破坏观感，必须在宿主层关掉。
///
/// 实现：`ICoreWebView2Settings3::AreBrowserAcceleratorKeysEnabled = false`
/// （官方口径：只关浏览器功能键，Ctrl+X/C/V/A/Z 等编辑键照常）+
/// `ICoreWebView2Settings::IsZoomControlEnabled = false`（Ctrl+滚轮缩放会把
/// 固定布局撑坏）。设置项按官方样例注记要到**下次导航**才生效，因此翻转
/// 后立刻补一次 `Reload()`——面板常驻隐藏，重载无感。读回当前值决定是否
/// 翻转：每个 WebView 实例最多重载一次，show 路径的重复加固不会反复刷。
///
/// macOS（WKWebView）/ Linux（WebKitGTK）没有这套浏览器快捷键，空实现；
/// 两端残留的 Ctrl+F 等由 `Picker.tsx` 的页面级按键守卫兜住。
///
/// **同步屏障**：`with_webview` 从工作线程调用只是投递（fire-and-forget），
/// 若加固落在 `show()` 之后，首次弹出会闪一帧 Reload 画面、快捷键翻转也赶
/// 不上首开。故统一经 `run_on_main_thread` 执行并等它完成（主线程内联执行，
/// 工作线程阻塞等待；闭包只做 COM 调用、不碰任何创建锁，无死锁面）。
///
/// **Reload 落地**：`Reload()` 是异步导航，同步屏障只保证「翻转动作」先于
/// show，不保证「导航完成」先于 show。show 紧随其后时页面正在重载，随后的
/// `picker-update` 会被重置中的页面吞掉（React 重新挂载、监听器重建），面板
/// 表现为「闪一下就空/透明」。故翻转触发了 Reload 时，在 worker 线程再等一拍
/// 让导航落地（睡 worker，不卡主线程）。
#[cfg(target_os = "windows")]
pub fn disable_webview_browser_shortcuts<R: tauri::Runtime>(
    window: &WebviewWindow<R>,
) -> HardenOutcome {
    let handle = window.app_handle().clone();
    let target = window.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let run = move || {
        let _ = tx.send(apply_browser_shortcut_kill(&target));
    };
    if let Err(e) = handle.run_on_main_thread(run) {
        log::warn!(
            "disable_webview_browser_shortcuts: dispatch failed for {}: {e}",
            window.label()
        );
        return HardenOutcome::Failed;
    }
    // 主线程调用时闭包已在上面内联跑完；工作线程在此等它完成再返回。
    match rx.recv_timeout(std::time::Duration::from_secs(2)) {
        Ok(HardenOutcome::AppliedAfterReload) => {
            // 本地 index.html 的 Reload 通常 <200ms，400ms 留余量。
            std::thread::sleep(std::time::Duration::from_millis(400));
            HardenOutcome::AppliedAfterReload
        }
        Ok(outcome) => outcome,
        Err(_) => {
            log::warn!(
                "disable_webview_browser_shortcuts: timed out waiting for {}",
                window.label()
            );
            HardenOutcome::Failed
        }
    }
}

#[cfg(target_os = "windows")]
fn apply_browser_shortcut_kill<R: tauri::Runtime>(window: &WebviewWindow<R>) -> HardenOutcome {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings3;
    use windows_core::Interface;

    let outcome = std::sync::Arc::new(std::sync::Mutex::new(HardenOutcome::Failed));
    let outcome_in = outcome.clone();
    let result = window.with_webview(move |platform| {
        let controller = platform.controller();
        let Ok(webview) = (unsafe { controller.CoreWebView2() }) else {
            log::warn!("disable_webview_browser_shortcuts: CoreWebView2 unavailable");
            *outcome_in.lock().unwrap_or_else(|p| p.into_inner()) = HardenOutcome::NotReady;
            return;
        };
        let Ok(settings) = (unsafe { webview.Settings() }) else {
            log::warn!("disable_webview_browser_shortcuts: Settings unavailable");
            *outcome_in.lock().unwrap_or_else(|p| p.into_inner()) = HardenOutcome::NotReady;
            return;
        };
        unsafe {
            let _ = settings.SetIsZoomControlEnabled(false);
            let _ = settings.SetAreDefaultContextMenusEnabled(false);
        }
        let Ok(settings3) = settings.cast::<ICoreWebView2Settings3>() else {
            // 旧 WebView2 运行时没有 Settings3：浏览器快捷键关不掉（Ctrl+F
            // 查找栏仍会弹），留痕便于诊断——页面层按键守卫兜不住浏览器 UI。
            log::warn!(
                "disable_webview_browser_shortcuts: ICoreWebView2Settings3 unavailable (old WebView2 runtime?); browser shortcuts stay enabled"
            );
            *outcome_in.lock().unwrap_or_else(|p| p.into_inner()) = HardenOutcome::Failed;
            return;
        };
        let mut enabled = windows_core::BOOL(1);
        if unsafe { settings3.AreBrowserAcceleratorKeysEnabled(&mut enabled) }.is_err() {
            log::warn!("disable_webview_browser_shortcuts: read-back failed");
            *outcome_in.lock().unwrap_or_else(|p| p.into_inner()) = HardenOutcome::Failed;
            return;
        }
        if !enabled.as_bool() {
            *outcome_in.lock().unwrap_or_else(|p| p.into_inner()) = HardenOutcome::Applied;
            return; // 已关过：不要重复 Reload
        }
        unsafe {
            if settings3.SetAreBrowserAcceleratorKeysEnabled(false).is_ok() {
                let _ = webview.Reload();
                *outcome_in.lock().unwrap_or_else(|p| p.into_inner()) =
                    HardenOutcome::AppliedAfterReload;
            } else {
                *outcome_in.lock().unwrap_or_else(|p| p.into_inner()) = HardenOutcome::Failed;
            }
        }
    });
    if let Err(e) = result {
        log::warn!(
            "disable_webview_browser_shortcuts: with_webview failed for {}: {e}",
            window.label()
        );
        return HardenOutcome::Failed;
    }
    let outcome = outcome.lock().unwrap_or_else(|p| p.into_inner());
    *outcome
}

#[cfg(not(target_os = "windows"))]
pub fn disable_webview_browser_shortcuts<R: tauri::Runtime>(
    _window: &WebviewWindow<R>,
) -> HardenOutcome {
    HardenOutcome::Applied
}

/// 关闭 WebView2 自带的浏览器右键菜单（返回 / 刷新 / 另存为 / 打印 / 检查）。
///
/// 与浏览器快捷键不同，`ICoreWebView2Settings::AreDefaultContextMenusEnabled = false`
/// 立即生效且**无需 `Reload()`**，同时**不会**抑制 DOM `contextmenu` 事件，因此
/// HUD 胶囊右键开 Hub、Hub 右键收起、Picker 右键收起等自定义交互完全不受影响。
#[cfg(target_os = "windows")]
pub fn disable_webview_context_menu<R: tauri::Runtime>(
    window: &WebviewWindow<R>,
) -> HardenOutcome {
    let handle = window.app_handle().clone();
    let target = window.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let run = move || {
        let _ = tx.send(apply_context_menu_kill(&target));
    };
    if let Err(e) = handle.run_on_main_thread(run) {
        log::warn!(
            "disable_webview_context_menu: dispatch failed for {}: {e}",
            window.label()
        );
        return HardenOutcome::Failed;
    }
    match rx.recv_timeout(std::time::Duration::from_secs(2)) {
        Ok(outcome) => outcome,
        Err(_) => {
            log::warn!(
                "disable_webview_context_menu: timed out waiting for {}",
                window.label()
            );
            HardenOutcome::Failed
        }
    }
}

#[cfg(target_os = "windows")]
fn apply_context_menu_kill<R: tauri::Runtime>(window: &WebviewWindow<R>) -> HardenOutcome {
    let outcome = std::sync::Arc::new(std::sync::Mutex::new(HardenOutcome::Failed));
    let outcome_in = outcome.clone();
    let result = window.with_webview(move |platform| {
        let controller = platform.controller();
        let Ok(webview) = (unsafe { controller.CoreWebView2() }) else {
            *outcome_in.lock().unwrap_or_else(|p| p.into_inner()) = HardenOutcome::NotReady;
            return;
        };
        let Ok(settings) = (unsafe { webview.Settings() }) else {
            *outcome_in.lock().unwrap_or_else(|p| p.into_inner()) = HardenOutcome::NotReady;
            return;
        };
        let mut enabled = windows_core::BOOL(1);
        if unsafe { settings.AreDefaultContextMenusEnabled(&mut enabled) }.is_err() {
            *outcome_in.lock().unwrap_or_else(|p| p.into_inner()) = HardenOutcome::Failed;
            return;
        }
        if !enabled.as_bool() {
            *outcome_in.lock().unwrap_or_else(|p| p.into_inner()) = HardenOutcome::Applied;
            return;
        }
        if unsafe { settings.SetAreDefaultContextMenusEnabled(false) }.is_ok() {
            *outcome_in.lock().unwrap_or_else(|p| p.into_inner()) = HardenOutcome::Applied;
        } else {
            *outcome_in.lock().unwrap_or_else(|p| p.into_inner()) = HardenOutcome::Failed;
        }
    });
    if result.is_err() {
        return HardenOutcome::Failed;
    }
    let final_outcome = *outcome.lock().unwrap_or_else(|p| p.into_inner());
    final_outcome
}

#[cfg(not(target_os = "windows"))]
pub fn disable_webview_context_menu<R: tauri::Runtime>(
    _window: &WebviewWindow<R>,
) -> HardenOutcome {
    HardenOutcome::Applied
}

/// 按窗口 label 一次性关闭 WebView2 默认右键菜单：已关则直接短路，避免每次
/// `Focused` / `show` 反复调 COM；尚未就绪时启动后台轻量重试。
fn disable_context_menu_once<R: tauri::Runtime>(window: &WebviewWindow<R>) -> HardenOutcome {
    let label = window.label();
    if let Some(flag) = context_menu_flag(label) {
        if flag.load(Ordering::Acquire) {
            return HardenOutcome::Applied;
        }
    }
    let outcome = disable_webview_context_menu(window);
    match outcome {
        HardenOutcome::Applied | HardenOutcome::AppliedAfterReload => {
            if let Some(flag) = context_menu_flag(label) {
                flag.store(true, Ordering::Release);
            }
        }
        HardenOutcome::NotReady => {
            schedule_context_menu_retry(window.app_handle(), label.to_string());
        }
        HardenOutcome::Failed => {}
    }
    outcome
}

fn schedule_context_menu_retry<R: tauri::Runtime>(app: &AppHandle<R>, label: String) {
    if label == MAIN_WINDOW_LABEL && MAIN_CONTEXT_MENU_RETRYING.swap(true, Ordering::AcqRel) {
        return;
    }
    let handle = app.clone();
    let is_main = label == MAIN_WINDOW_LABEL;
    std::thread::spawn(move || {
        for delay_ms in [600u64, 1200u64, 2400u64] {
            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
            if let Some(flag) = context_menu_flag(&label) {
                if flag.load(Ordering::Acquire) {
                    break;
                }
            }
            let Some(win) = handle.get_webview_window(&label) else {
                break;
            };
            match disable_webview_context_menu(&win) {
                HardenOutcome::Applied | HardenOutcome::AppliedAfterReload => {
                    if let Some(flag) = context_menu_flag(&label) {
                        flag.store(true, Ordering::Release);
                    }
                    break;
                }
                HardenOutcome::Failed => break,
                HardenOutcome::NotReady => continue,
            }
        }
        if is_main {
            MAIN_CONTEXT_MENU_RETRYING.store(false, Ordering::Release);
        }
    });
}

/// Ask the WebView2 runtime for a **fully transparent** default background
/// *before* it creates its environment, through the documented
/// `WEBVIEW2_DEFAULT_BACKGROUND_COLOR` environment variable.
///
/// Why this exists (0.5.7 white-flash fix): the capsule windows are
/// `transparent: true`, and the layer WebView2 paints *underneath* the page -
/// its `DefaultBackgroundColor` - is **white** by default (MSDN: "The default
/// value for this property is white"; it "renders this color when there is no
/// web content loaded such as before the initial navigation or between
/// navigations"). Every time the window's surface is (re)established the
/// runtime/DWM can present a frame before the page content for that state
/// exists, and what shows is that white default background. Two documented
/// triggers match the reported symptoms exactly:
///
/// * **`show()` of a hidden transparent window** - the session capsule is
///   `hide()`/`show()`n around every session (tauri#14515, "Creating a hidden
///   transparent window results in a white flash when displayed"; also
///   WebView2Feedback#5607: a white flash "when transforming the bounds of the
///   WebView or any other changes to it ... When showing it it's fine").
/// * **a bounds change** - the stale-bar nudge
///   ([`clear_webview_ghost_titlebar`]) resizes the window by 1px; it is only
///   ever run while the window is **hidden** (see that function's invariant),
///   because on a *visible* transparent window the same bounds change is what
///   made WebView2 present a white frame (the 0.5.9 bug).
///
/// `wry` already sets `DefaultBackgroundColor` to transparent for
/// `transparent: true` windows, but it does so through the *property*
/// (`ICoreWebView2ControllerOptions3::SetDefaultBackgroundColor` at controller
/// creation, then the controller property again after). MSDN documents that
/// this is not enough to avoid the flash: "There is a known issue with
/// background color where just setting the color by property can still leave
/// the app with a white flicker before the `DefaultBackgroundColor` property
/// takes effect. Setting the color via environment variable solves this
/// issue." The environment variable is read once, when the WebView2
/// environment is created, so the transparent value is in force before the
/// first frame is ever composited.
///
/// Value format (MSDN): hex ARGB, optionally `0x`-prefixed; fewer than 8 digits
/// are treated as `00`-prefixed, i.e. transparent. `00000000` is fully
/// transparent. A value that is already present in the environment is left
/// untouched, so an operator/CI override always wins.
///
/// MUST run before any webview exists (the value is consumed when the WebView2
/// environment is created), which is why `lib.rs` calls it as the first
/// statement of `run()`.
#[cfg(target_os = "windows")]
pub fn enable_transparent_webview_background() {
    const VAR: &str = "WEBVIEW2_DEFAULT_BACKGROUND_COLOR";
    // Only set a default: never clobber an explicit override.
    if std::env::var_os(VAR).is_none() {
        std::env::set_var(VAR, "00000000");
    }
}

/// Non-Windows stub: `WEBVIEW2_DEFAULT_BACKGROUND_COLOR` is a WebView2 (Windows)
/// concept, and wry already keeps the other platforms' transparency intact.
#[cfg(not(target_os = "windows"))]
pub fn enable_transparent_webview_background() {}

/// Apply the per-window hardening to every window that exists right now.
///
/// Called from `setup` as the best-effort first pass. If a window (typically
/// the overlay) is not there yet at that point nothing is lost: the hardening
/// is re-applied on every show path (`overlay_show`, [`ensure_main_window`]),
/// which is the authoritative application point.
pub fn harden_app_windows<R: tauri::Runtime>(app: &AppHandle<R>) {
    for (label, window) in app.webview_windows() {
        match label.as_str() {
            MAIN_WINDOW_LABEL => {
                harden_main_window(&window);
            }
            // The session capsule is the overlay's twin (same shape, same
            // no-activate / no-frame requirements), so it gets the same
            // hardening pass. The picker stays focusable (keyboard nav) and owns
            // its own search UI, so it gets frame hardening + WebView2 browser
            // shortcut suppression without `WS_EX_NOACTIVATE`.
            OVERLAY_WINDOW_LABEL | SESSION_WINDOW_LABEL | HUB_WINDOW_LABEL => {
                harden_overlay_window(&window);
            }
            BACKGROUND_WINDOW_LABEL => {
                let _ = disable_context_menu_once(&window);
            }
            PICKER_WINDOW_LABEL => {
                // WebView2 初始化是异步的：setup 阶段大概率拿不到 CoreWebView2
                // （NotReady）。延迟重试——此时窗口仍隐藏，翻转 + Reload 无感；
                // 用户首次按侧键时守卫已生效，show 路径不再 Reload（那才是
                // 「闪一下就没了」的根因）。
                match harden_picker_window(&window) {
                    HardenOutcome::Applied | HardenOutcome::AppliedAfterReload => {
                        PICKER_WEBVIEW_HARDENED.store(true, Ordering::Release);
                    }
                    HardenOutcome::NotReady => {
                        let app = app.clone();
                        std::thread::spawn(move || {
                            for delay_ms in [800u64, 1600u64] {
                                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                                if PICKER_WEBVIEW_HARDENED.load(Ordering::Acquire) {
                                    break;
                                }
                                if let Some(win) = app.get_webview_window(PICKER_WINDOW_LABEL) {
                                    match harden_picker_window(&win) {
                                        HardenOutcome::Applied | HardenOutcome::AppliedAfterReload => {
                                            break;
                                        }
                                        HardenOutcome::Failed => break,
                                        HardenOutcome::NotReady => continue,
                                    }
                                } else {
                                    break;
                                }
                            }
                        });
                    }
                    HardenOutcome::Failed => {}
                }
            }
            RESULT_WINDOW_LABEL => {
                match harden_result_window(&window) {
                    HardenOutcome::Applied | HardenOutcome::AppliedAfterReload => {
                        RESULT_WEBVIEW_HARDENED.store(true, Ordering::Release);
                    }
                    HardenOutcome::NotReady => {
                        let app = app.clone();
                        std::thread::spawn(move || {
                            for delay_ms in [800u64, 1600u64] {
                                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                                if RESULT_WEBVIEW_HARDENED.load(Ordering::Acquire) {
                                    break;
                                }
                                if let Some(win) = app.get_webview_window(RESULT_WINDOW_LABEL) {
                                    match harden_result_window(&win) {
                                        HardenOutcome::Applied | HardenOutcome::AppliedAfterReload => {
                                            break;
                                        }
                                        HardenOutcome::Failed => break,
                                        HardenOutcome::NotReady => continue,
                                    }
                                } else {
                                    break;
                                }
                            }
                        });
                    }
                    HardenOutcome::Failed => {}
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Launch-source detection (autostart marker)
// ---------------------------------------------------------------------------

/// The marker argument `tauri_plugin_autostart::init` writes into the
/// launch-at-login entry (`"{exe path}" --autostart` in the Run registry key /
/// launch agent / desktop file). Its presence in the process argv is the *only*
/// thing that tells an OS-triggered login start apart from a manual launch:
/// without it both arrive as a plain start and the main window popped at every
/// login. Manual launches never carry it, so they keep showing the main window.
pub const AUTOSTART_LAUNCH_ARG: &str = "--autostart";

/// True when any of `args` carries [`AUTOSTART_LAUNCH_ARG`]. Separate from
/// [`launched_by_autostart`] so the single-instance callback can check the
/// *second* process's argv (the marker travels through the plugin's argv
/// hand-off) instead of this process's.
pub fn has_autostart_arg<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    args.into_iter()
        .any(|arg| arg.as_ref() == AUTOSTART_LAUNCH_ARG)
}

/// True when *this* process was started by the OS autostart entry. Checked in
/// `lib.rs`'s `setup`: an autostart launch must keep the main window completely
/// hidden (tray + HUD capsule only), while a manual launch shows it through the
/// regular hardened open path.
pub fn launched_by_autostart() -> bool {
    has_autostart_arg(std::env::args())
}

// ---------------------------------------------------------------------------
// Main window hide-to-tray / delayed-destroy lifecycle
// ---------------------------------------------------------------------------

/// Cancel any pending delayed destroy of the main window (it is being reopened
/// or the app is about to do something else with it).
pub fn cancel_main_window_destroy() {
    DESTROY_GENERATION.fetch_add(1, Ordering::SeqCst);
}

/// Hide the main window to the tray and arm the delayed destroy of its WebView.
/// Shared by every CloseRequested path (`lib.rs`'s global handler and the
/// rebuilt window's own listener); idempotent, so double registration is safe.
pub fn hide_main_window_to_tray<R: tauri::Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = window.hide();
    }
    schedule_main_window_destroy(app);
}

/// Arm (or re-arm) the delayed destroy of the hidden main window.
///
/// Only the newest timer acts: the generation captured here must still be the
/// current one when the timer fires, so "hide -> reopen within 5 minutes" can
/// never be destroyed by the older timer (and neither can a hide -> reopen ->
/// hide sequence get torn down early).
pub fn schedule_main_window_destroy<R: tauri::Runtime>(app: &AppHandle<R>) {
    schedule_delayed_destroy(
        app,
        MAIN_WINDOW_LABEL,
        MAIN_DESTROY_DELAY,
        &DESTROY_GENERATION,
        || false,
    );
}

/// Arm (or re-arm) a delayed destroy of a hidden window's WebView.
///
/// Only the newest timer acts: the generation captured here must still be the
/// current one when the timer fires, so "hidden -> reused within `delay`" can
/// never be destroyed by an older timer (and neither can a hide -> reuse ->
/// hide sequence get torn down early). A window that is still visible, whose
/// visibility cannot be determined, or whose panel is still marked open
/// (`busy()`) when the timer fires is left alone and the timer re-arms itself
/// for another `delay`. Shared by the main window hide-to-tray path and the
/// picker / hub idle-destroy path.
fn schedule_delayed_destroy<R: tauri::Runtime>(
    app: &AppHandle<R>,
    label: &'static str,
    delay: std::time::Duration,
    generation: &'static AtomicU64,
    busy: fn() -> bool,
) {
    let gen = generation.fetch_add(1, Ordering::SeqCst) + 1;
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(delay).await;
        // Run the final checks and the destroy on the main thread: `destroy`
        // must not be invoked from a WebView2 callback, and re-checking the
        // generation at execution time closes the race with a concurrent
        // reopen (the ensure/open paths arm a newer generation before handing
        // the window out).
        let checker = handle.clone();
        let result = handle.run_on_main_thread(move || {
            if generation.load(Ordering::SeqCst) != gen {
                return; // stale timer: the window was reopened in the meantime
            }
            // 会话仍开着（面板已易主在先，show 可能在途）：不碰，补挂再等。
            if busy() {
                schedule_delayed_destroy(&checker, label, delay, generation, busy);
                return;
            }
            let Some(window) = checker.get_webview_window(label) else {
                return;
            };
            // 仍可见（或可见性未知）：本次不销毁，按原延迟补挂再等一轮——
            // 面板跨过首个延迟仍开着时，隐藏后由下一轮定时器回收；可见性
            // 查询失败按「未知」处理（补挂），绝不冒进销毁。
            if !matches!(window.is_visible(), Ok(false)) {
                schedule_delayed_destroy(&checker, label, delay, generation, busy);
                return;
            }
            // `destroy` (unlike `close`) force-closes without emitting another
            // CloseRequested, so no hide/destroy loop can form. The tray Quit
            // path stays the only real exit; process exit reclaims whatever is
            // still pending.
            if let Err(e) = window.destroy() {
                log::warn!("{label} window destroy failed: {e}");
            }
        });
        if let Err(e) = result {
            log::warn!("{label} destroy dispatch failed: {e}");
        }
    });
}

/// Get the main window, rebuilding it on demand after a delayed destroy.
///
/// Every "open the main window" path must reach this function (via
/// [`open_main_window`]) instead of `AppHandle::get_webview_window("main")`,
/// which silently returns `None` once the window has been destroyed. The
/// rebuilt window keeps the exact shape of the `main` entry in
/// `tauri.conf.json` and the `"main"` label the renderer relies on.
///
/// Also cancels any pending delayed destroy (before anything else, so a timer
/// firing mid-rebuild sees the bumped generation and gives up) and re-applies
/// the Windows focus-frame hardening so every show/set_focus path is covered.
///
/// Threading: only call from worker threads - see [`MAIN_CREATION_LOCK`].
///
/// `route` is only consulted when the window must be rebuilt (it is baked into
/// the new window's URL); an already-live window keeps its current document.
pub fn ensure_main_window<R: tauri::Runtime>(
    app: &AppHandle<R>,
    route: &str,
) -> Option<WebviewWindow<R>> {
    cancel_main_window_destroy();
    let _guard = MAIN_CREATION_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        harden_main_window(&window);
        return Some(window);
    }
    match build_main_window(app, route) {
        Ok(window) => Some(window),
        Err(e) => {
            // A concurrent open won the race (duplicate label) or creation
            // failed transiently: prefer the winner's window over giving up.
            log::warn!("main window build failed ({e}); falling back to the existing window");
            let window = app.get_webview_window(MAIN_WINDOW_LABEL)?;
            harden_main_window(&window);
            Some(window)
        }
    }
}

/// Show (and focus) the main window at `route`, rebuilding it if the delayed
/// destroy already reclaimed it. Safe to call from any event handler or
/// command: the get-or-create runs on a dedicated worker thread so the main
/// thread is always free to process the window-creation message (creating a
/// webview window while blocking the main thread deadlocks on Windows,
/// wry#583).
///
/// `route` is the hash route to land on (`"/home"`, `"/settings"`, …): a
/// rebuilt window boots straight into it (URL fragment), and a live window is
/// steered there via `hashchange` so e.g. a tray click always opens the main
/// interface instead of whatever page was last up. Unknown values fall back to
/// `"/home"` — the route is embedded in a `eval`ed script and a URL fragment,
/// so only the known set is ever passed through.
pub fn open_main_window<R: tauri::Runtime>(app: &AppHandle<R>, route: &str) {
    let handle = app.clone();
    let route = match route {
        "/settings" | "/history" | "/history/voice" | "/history/translate" | "/history/polish"
        | "/history/explain" => route.to_string(),
        _ => "/home".to_string(),
    };
    std::thread::spawn(move || match ensure_main_window(&handle, &route) {
        Some(window) => {
            // Steering a live window: same value on a fresh build (whose URL
            // already carries the fragment) is a no-op, so this is safe either
            // way and removes the "which case am I in" bookkeeping. The route
            // is JSON-escaped first so it can only ever be a string literal.
            let route_js =
                serde_json::to_string(route.as_str()).unwrap_or_else(|_| "\"/home\"".into());
            let _ = window.eval(&format!("window.location.hash = {route_js}"));
            let _ = window.show();
            let _ = window.set_focus();
        }
        None => log::error!("open_main_window: main window is unavailable"),
    });
}

/// Rebuild the main window with the exact same shape as the `main` entry in
/// `tauri.conf.json` (1100x720, **fixed size** - not resizable, not maximizable,
/// `decorations: false`, centered). Keep the two in sync when the config
/// changes. The size is deliberately locked: the shell (sidebar + route views)
/// is laid out for this viewport, and a maximized / freely resized window only
/// stretched the empty area around the centered content column.
///
/// One deliberate difference: `tauri.conf.json` creates the window **hidden**
/// (`"visible": false"`, so an autostart launch can stay silent - see
/// [`launched_by_autostart`]), while this builder leaves it visible. That is
/// correct here because a rebuild is only ever reached from an *open* path
/// ([`open_main_window`] - tray / settings hotkey / single-instance /
/// `show_settings_window`), which is about to `show()` + `set_focus()` anyway;
/// the config-created window is the only one that must be able to start hidden.
///
/// `route` is the app hash route the rebuilt window boots into (e.g. `"/home"`,
/// `"/settings"`), baked into the URL so the very first render lands on the
/// requested page even before any event could be delivered.
fn build_main_window<R: tauri::Runtime>(
    app: &AppHandle<R>,
    route: &str,
) -> tauri::Result<WebviewWindow<R>> {
    let window = tauri::WebviewWindowBuilder::new(
        app,
        MAIN_WINDOW_LABEL,
        tauri::WebviewUrl::App(format!("index.html#{route}").into()),
    )
    .title("芷若")
    .inner_size(1100.0, 720.0)
    .resizable(false)
    .maximizable(false)
    .fullscreen(false)
    .center()
    .decorations(false)
    .build()?;

    // `Builder::on_window_event` in `lib.rs` covers the windows created from
    // `tauri.conf.json`; register the same CloseRequested -> hide + delayed
    // destroy behavior explicitly for this rebuilt window so its close button
    // can never really close it. (Both handlers firing would be harmless:
    // hide and the generation-based schedule are idempotent.)
    let handle = window.app_handle().clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            hide_main_window_to_tray(&handle);
        }
    });

    // Never leave a freshly built window with the system focus frame or default context menu.
    MAIN_CONTEXT_MENU_DISABLED.store(false, Ordering::Release);
    harden_main_window(&window);
    Ok(window)
}

// ---------------------------------------------------------------------------
// HUD overlay rebuild lifecycle
// ---------------------------------------------------------------------------

/// Get the HUD overlay window, rebuilding it on demand if a close path
/// destroyed it.
///
/// The capsule is normally only hidden (`commands::overlay_hide`), and the
/// `CloseRequested` handler in `lib.rs` converts a renderer close into a
/// hidden window. But any path that really destroys the overlay (e.g. a
/// `close()` racing the handler on older builds) would otherwise make the
/// capsule permanently irrecoverable: `AppHandle::get_webview_window` silently
/// returns `None` and every show path becomes a no-op. Rebuilding here keeps
/// the guarantee "the tray can always bring the capsule back".
///
/// Threading: only call from worker threads - see [`OVERLAY_CREATION_LOCK`].
pub fn ensure_overlay_window<R: tauri::Runtime>(app: &AppHandle<R>) -> Option<WebviewWindow<R>> {
    let _guard = OVERLAY_CREATION_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(window) = app.get_webview_window(OVERLAY_WINDOW_LABEL) {
        harden_overlay_window(&window);
        return Some(window);
    }
    match build_overlay_window(app) {
        Ok(window) => Some(window),
        Err(e) => {
            // A concurrent rebuild won the race (duplicate label) or creation
            // failed transiently: prefer the existing window over giving up.
            log::warn!("overlay window build failed ({e}); falling back to the existing window");
            let window = app.get_webview_window(OVERLAY_WINDOW_LABEL)?;
            harden_overlay_window(&window);
            Some(window)
        }
    }
}

/// Rebuild the HUD overlay with the same shape as the `overlay` entry in
/// `tauri.conf.json` (280x64, decorations off, **shadow off**, transparent,
/// always-on-top, skip-taskbar, not initially focused, hidden until shown). Keep
/// the two in sync when the config changes. `shadow(false)` matters: on Windows
/// the default `true` gives an undecorated window a DWM frame (border + shadow +
/// rounded corners) drawn in a non-client band around the capsule - the extra
/// rectangle the capsule must not have.
fn build_overlay_window<R: tauri::Runtime>(app: &AppHandle<R>) -> tauri::Result<WebviewWindow<R>> {
    let window = tauri::WebviewWindowBuilder::new(
        app,
        OVERLAY_WINDOW_LABEL,
        tauri::WebviewUrl::App("index.html".into()),
    )
    .title("芷若")
    .inner_size(280.0, 64.0)
    .resizable(false)
    .decorations(false)
    .shadow(false)
    .transparent(true)
    .always_on_top(true)
    .skip_taskbar(true)
    .focused(false)
    // Keep in sync with the `overlay` entry in `tauri.conf.json`: the capsule
    // must be non-focusable so tao's own style writes keep `WS_EX_NOACTIVATE`
    // (see `harden_overlay_window` - a focusable window is activated by
    // `ShowWindow(SW_SHOW)` and WebView2 then paints its ghost titlebar).
    .focusable(false)
    .visible(false)
    .build()?;

    // Same CloseRequested -> hide behavior as the config-created window (the
    // global `Builder::on_window_event` handler in `lib.rs` may already cover
    // this rebuilt window; registering here is idempotent belt-and-braces,
    // exactly like `build_main_window` above - hide and the flag sync are
    // repeatable without side effects).
    let handle = window.app_handle().clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            crate::commands::hide_overlay(&handle);
        }
    });

    // Never leave a freshly built overlay without its no-activate hardening.
    OVERLAY_CONTEXT_MENU_DISABLED.store(false, Ordering::Release);
    harden_overlay_window(&window);
    Ok(window)
}

// ---------------------------------------------------------------------------
// Session capsule rebuild lifecycle
// ---------------------------------------------------------------------------

/// Get the session capsule window, rebuilding it on demand if a close path
/// destroyed it.
///
/// The session window (fixed bottom-center session visuals, shown by
/// `commands::session_show` on every session start) is normally only hidden
/// (`commands::session_hide`), and the `CloseRequested` handler in `lib.rs`
/// converts a renderer close into a hidden window. The rebuild mirrors
/// [`ensure_overlay_window`]: if a close path ever really destroyed the
/// window, `AppHandle::get_webview_window` would silently return `None` and
/// every session start would silently lose its capsule — rebuilding here keeps
/// "a session start can always bring the capsule up".
///
/// Threading: only call from worker threads - see [`SESSION_CREATION_LOCK`].
pub fn ensure_session_window<R: tauri::Runtime>(app: &AppHandle<R>) -> Option<WebviewWindow<R>> {
    let _guard = SESSION_CREATION_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(window) = app.get_webview_window(SESSION_WINDOW_LABEL) {
        harden_overlay_window(&window);
        return Some(window);
    }
    match build_session_window(app) {
        Ok(window) => Some(window),
        Err(e) => {
            // A concurrent rebuild won the race (duplicate label) or creation
            // failed transiently: prefer the existing window over giving up.
            log::warn!("session window build failed ({e}); falling back to the existing window");
            let window = app.get_webview_window(SESSION_WINDOW_LABEL)?;
            harden_overlay_window(&window);
            Some(window)
        }
    }
}

/// Rebuild the session capsule with the same shape as the `session` entry in
/// `tauri.conf.json` (280x64, decorations off, **shadow off**, transparent,
/// always-on-top, skip-taskbar, not initially focused, hidden until shown).
/// Keep the three in sync when the config changes - the shape is identical to
/// [`build_overlay_window`] on purpose: the session capsule reuses the
/// overlay's whole Windows hardening stack (no-activate, no DWM frame, no
/// opaque backdrop) and its rendering surface.
fn build_session_window<R: tauri::Runtime>(app: &AppHandle<R>) -> tauri::Result<WebviewWindow<R>> {
    let window = tauri::WebviewWindowBuilder::new(
        app,
        SESSION_WINDOW_LABEL,
        tauri::WebviewUrl::App("index.html".into()),
    )
    .title("芷若")
    .inner_size(280.0, 64.0)
    .resizable(false)
    .decorations(false)
    .shadow(false)
    .transparent(true)
    .always_on_top(true)
    .skip_taskbar(true)
    .focused(false)
    // Same as `build_overlay_window`: non-focusable, so tao's style writes keep
    // `WS_EX_NOACTIVATE` and `show()` cannot activate the capsule (activating it
    // is what makes WebView2 paint its ghost titlebar). Keep in sync with the
    // `session` entry in `tauri.conf.json`.
    .focusable(false)
    .visible(false)
    .build()?;

    // Same CloseRequested -> hide behavior as the config-created window (the
    // global `Builder::on_window_event` handler in `lib.rs` may already cover
    // this rebuilt window; registering here is idempotent belt-and-braces,
    // exactly like `build_overlay_window` above). Note this only *hides* — it
    // must never touch the overlay's persisted visibility flag.
    let handle = window.app_handle().clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            crate::commands::hide_session(&handle);
        }
    });

    // Never leave a freshly built session capsule without its hardening.
    SESSION_CONTEXT_MENU_DISABLED.store(false, Ordering::Release);
    harden_overlay_window(&window);
    Ok(window)
}

// ---------------------------------------------------------------------------
// Selection hub window rebuild lifecycle
// ---------------------------------------------------------------------------

/// Get the selection-hub window, rebuilding it on demand if a close path
/// destroyed it. Mirrors [`ensure_overlay_window`]: the hub is normally only
/// hidden (`hub::close_hub`), and a `CloseRequested` converts into a hide —
/// rebuilding here keeps "right-clicking the capsule can always open the hub".
///
/// Threading: only call from worker / async threads - see [`HUB_CREATION_LOCK`].
pub fn ensure_hub_window<R: tauri::Runtime>(app: &AppHandle<R>) -> Option<WebviewWindow<R>> {
    let _guard = HUB_CREATION_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let window = if let Some(window) = app.get_webview_window(HUB_WINDOW_LABEL) {
        harden_overlay_window(&window);
        window
    } else {
        match build_hub_window(app) {
            Ok(window) => window,
            Err(e) => {
                // A concurrent rebuild won the race (duplicate label) or creation
                // failed transiently: prefer the existing window over giving up.
                log::warn!("hub window build failed ({e}); falling back to the existing window");
                let window = app.get_webview_window(HUB_WINDOW_LABEL)?;
                harden_overlay_window(&window);
                window
            }
        }
    };
    // 0.19.8 起面板 WebView **不再空闲销毁**：面板窗口小（260×260 / 320×380）、
    // 页面简单，常驻渲染进程约 30–50MB/个——省这点内存换来的却是重建冷启动
    // 竞态（destroy 撞上 show = 面板闪现即消失）。隐藏期的系统回收由
    // [`start_panel_keepalive`] 的定期 eval 兜住。
    Some(window)
}

/// Rebuild the hub with the same shape as the `hub` entry in
/// `tauri.conf.json` (square, decorations off, **shadow off**, transparent,
/// always-on-top, skip-taskbar, not initially focused, hidden until shown).
/// It reuses the overlay capsule's whole Windows hardening stack (no-activate,
/// no DWM frame, no opaque backdrop) — same shape, same requirements.
fn build_hub_window<R: tauri::Runtime>(app: &AppHandle<R>) -> tauri::Result<WebviewWindow<R>> {
    let window = tauri::WebviewWindowBuilder::new(
        app,
        HUB_WINDOW_LABEL,
        tauri::WebviewUrl::App("index.html".into()),
    )
    .title("芷若")
    .inner_size(crate::hub::HUB_WINDOW_SIZE, crate::hub::HUB_WINDOW_SIZE)
    .resizable(false)
    .decorations(false)
    .shadow(false)
    .transparent(true)
    .always_on_top(true)
    .skip_taskbar(true)
    .focused(false)
    // Same as `build_overlay_window`: non-focusable, so tao's style writes keep
    // `WS_EX_NOACTIVATE` and `show()` cannot activate the hub (activating it is
    // what makes WebView2 paint its ghost titlebar). Keep in sync with the
    // `hub` entry in `tauri.conf.json`.
    .focusable(false)
    .visible(false)
    .build()?;

    // CloseRequested -> hide (never destroy), same belt-and-braces as the
    // other capsule windows.
    let handle = window.app_handle().clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            crate::hub::close_hub(&handle);
        }
    });

    HUB_CONTEXT_MENU_DISABLED.store(false, Ordering::Release);
    harden_overlay_window(&window);
    Ok(window)
}

// ---------------------------------------------------------------------------
// Quick-insert picker window rebuild lifecycle
// ---------------------------------------------------------------------------

/// Get the quick-insert picker window, rebuilding it on demand if a close
/// path destroyed it. Mirrors [`ensure_hub_window`]: the picker is normally
/// only hidden (`picker::close_picker`), and a `CloseRequested` converts into
/// a hide — rebuilding here keeps "the side button can always open the panel".
///
/// Threading: only call from worker / async threads — see [`PICKER_CREATION_LOCK`].
pub fn ensure_picker_window<R: tauri::Runtime>(app: &AppHandle<R>) -> Option<WebviewWindow<R>> {
    let _guard = PICKER_CREATION_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let window = if let Some(window) = app.get_webview_window(PICKER_WINDOW_LABEL) {
        let _ = window.set_focusable(true);
        #[cfg(target_os = "windows")]
        harden_window_frame(&window);
        if !PICKER_WEBVIEW_HARDENED.load(Ordering::Acquire) {
            let _ = harden_picker_window(&window);
        }
        window
    } else {
        match build_picker_window(app) {
            Ok(window) => window,
            Err(e) => {
                log::warn!("picker window build failed ({e}); falling back to the existing window");
                let window = app.get_webview_window(PICKER_WINDOW_LABEL)?;
                harden_picker_window(&window);
                window
            }
        }
    };
    // 0.19.8 起面板 WebView **不再空闲销毁**（同 [`ensure_hub_window`]）：面板
    // 常驻渲染进程约 30–50MB，省这点内存换来的却是销毁撞上 show 的冷启动竞态
    // （闪现即消失）。隐藏期 WebView2 系统回收由 [`start_panel_keepalive`] 的
    // 定期 eval 兜住——页面始终是热的，show 出来就有内容。
    Some(window)
}

/// Rebuild the picker with the same shape as the `picker` entry in
/// `tauri.conf.json` (320×380, decorations off, shadow off, transparent,
/// always-on-top, skip-taskbar, hidden until shown).
///
/// 与 hub 的关键差异：**可聚焦**（`focusable(true)`）——面板要方向键 +
/// Enter 键盘速选，必须收键盘输入（hub 是纯点击面板所以 non-focusable）。
/// 聚焦后的焦点边框与 WebView2 ghost titlebar 由 [`harden_picker_window`]
/// 抑制边框/DWM 兜住（不再附加 `WS_EX_NOACTIVATE`）。
fn build_picker_window<R: tauri::Runtime>(app: &AppHandle<R>) -> tauri::Result<WebviewWindow<R>> {
    let window = tauri::WebviewWindowBuilder::new(
        app,
        PICKER_WINDOW_LABEL,
        tauri::WebviewUrl::App("index.html".into()),
    )
    .title("芷若")
    .inner_size(crate::picker::PICKER_WINDOW_W, crate::picker::PICKER_WINDOW_H)
    .resizable(false)
    .decorations(false)
    .shadow(false)
    .transparent(true)
    .always_on_top(true)
    .skip_taskbar(true)
    .focused(false)
    .focusable(true)
    .visible(false)
    .build()?;

    // CloseRequested -> hide (never destroy), same belt-and-braces as the
    // other capsule windows.
    let handle = window.app_handle().clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            crate::picker::close_picker(&handle);
        }
    });

    PICKER_WEBVIEW_HARDENED.store(false, Ordering::Release);
    PICKER_CONTEXT_MENU_DISABLED.store(false, Ordering::Release);
    harden_picker_window(&window);
    Ok(window)
}

// ---------------------------------------------------------------------------
// Selection result floating popup rebuild lifecycle
// ---------------------------------------------------------------------------

/// 获取独立选区结果浮窗（`result`），若被销毁则按需重建（仅工作 / 异步线程调用）。
/// 与 `picker` 一样常驻保活、不空闲销毁，`CloseRequested` 仅转隐藏绝不销毁。
pub fn ensure_result_window<R: tauri::Runtime>(app: &AppHandle<R>) -> Option<WebviewWindow<R>> {
    let _guard = RESULT_CREATION_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(window) = app.get_webview_window(RESULT_WINDOW_LABEL) {
        let _ = window.set_focusable(true);
        #[cfg(target_os = "windows")]
        harden_result_frame(&window);
        // 已硬化过的窗口绝不重复走同步屏障 / Reload，避免后台任务回调期出现卡顿或白闪。
        if !RESULT_WEBVIEW_HARDENED.load(Ordering::Acquire) {
            let _ = harden_result_window(&window);
        } else {
            let _ = disable_context_menu_once(&window);
        }
        return Some(window);
    }
    match build_result_window(app) {
        Ok(window) => Some(window),
        Err(e) => {
            log::warn!("result window build failed ({e}); falling back to existing window");
            let window = app.get_webview_window(RESULT_WINDOW_LABEL)?;
            let _ = window.set_focusable(true);
            #[cfg(target_os = "windows")]
            harden_result_frame(&window);
            if !RESULT_WEBVIEW_HARDENED.load(Ordering::Acquire) {
                let _ = harden_result_window(&window);
            }
            Some(window)
        }
    }
}

/// 按 `tauri.conf.json` 的 `result` 条目同形重建结果浮窗（440×340、无边框、透明、
/// 无重定向位图防白闪、置顶、不进任务栏、可聚焦但不首启夺焦、初始隐藏）。
fn build_result_window<R: tauri::Runtime>(app: &AppHandle<R>) -> tauri::Result<WebviewWindow<R>> {
    let window = tauri::WebviewWindowBuilder::new(
        app,
        RESULT_WINDOW_LABEL,
        tauri::WebviewUrl::App("index.html".into()),
    )
    .title("芷若")
    .inner_size(crate::result_popup::RESULT_CARD_W, crate::result_popup::RESULT_CARD_H)
    .resizable(false)
    .decorations(false)
    .shadow(false)
    .transparent(true)
    .no_redirection_bitmap(true)
    .always_on_top(true)
    .skip_taskbar(true)
    .focused(false)
    .focusable(true)
    .visible(false)
    .build()?;

    let handle = window.app_handle().clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            crate::result_popup::close_result(&handle, None);
        }
    });

    RESULT_WEBVIEW_HARDENED.store(false, Ordering::Release);
    RESULT_CONTEXT_MENU_DISABLED.store(false, Ordering::Release);
    harden_result_window(&window);
    Ok(window)
}
