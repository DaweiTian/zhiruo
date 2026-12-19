//! 快速插入面板（鼠标侧键 X1/X2 唤出，label `picker`）。
//!
//! 形态（产品定稿，见《docs/功能方案设计.md》批次一）：
//!
//! * **手势**：X1/X2 全接管，单击即开（`mouse.rs` 吞事件后 enqueue 到
//!   [`toggle`]）；面板打开时再按一次侧键 = 收起（开关语义，不叠层）。
//! * **面板**：新窗口贴鼠标指针弹出（约 320×380），整只钳进锚点所在屏幕
//!   的工作区（复用 [`OverlayFrame`] 的夹取）；顶部页签切换「剪贴板 /
//!   常用词」（默认剪贴板页签）——单页签独占列表区，常用词再多也不会把
//!   剪贴板顶出可视区；←/→ 切页签，方向键 + Enter 键盘速选，Esc / 点外 /
//!   再按侧键收起。
//! * **落点**：X1 默认「常用词」页签、X2 默认「剪贴板」页签；`picker.x1Action`
//!   / `picker.x2Action` 可改成 `snippets | clipboard | both | hub`
//!   （`both` = 默认剪贴板页签；`hub` 不开本面板，`mouse.rs` 路由到选区
//!   快捷 hub）。
//! * **注入**：点选条目走 `inject::inject_text_with_mode`（按 `inject.mode`
//!   分派，设计 2.2 兼容回退）；图片条目走 `commands::picker_insert_image`
//!   → `inject::paste_image`（图片只能剪贴板粘贴）。插入前把前台窗口还给
//!   先前应用（[`restore_foreground_if`]，代际守卫）——面板是可聚焦窗口
//!   （键盘导航需要），不还焦点的话 Ctrl/V 会打进面板自己。
//! * **常用词**：手动管理在 `picker.userSnippets`（设置页编辑；0.11 面板
//!   条目按钮可固定 / 删除——固定 = 从剪贴板历史**移动**进来，见
//!   `commands::pin_clipboard_entry`）；从历史学的候选（[`ngram_candidates`]）
//!   只进候选列表，人工确认才入库。
//!
//! 窗口生命周期照 `hub.rs` 的按需重建 + 点外收起模式（`windowing.rs`）。

use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, Runtime};

/// 面板窗口的默认逻辑尺寸（与 `tauri.conf.json` 的 `picker` 条目一致）。
/// 宽度可被用户拖右缘把手调整（`picker.panelWidth`，[`resize_picker_width`]），
/// 打开时一律按持久化宽度落位——高度固定。
pub const PICKER_WINDOW_W: f64 = 320.0;
pub const PICKER_WINDOW_H: f64 = 380.0;

/// 弹出握手超时（ms）：窗口保持隐藏等待渲染层应用完新数据并测量好长条目折叠。
/// 正常热窗口 1~2 帧（~10-16ms）即返回；上限兜底冷启动重载 / 渲染异常仍能开窗。
const PICKER_READY_TIMEOUT_MS: u64 = 40;

/// 关闭淡出时长（ms）：通知渲染层播淡出动画后，等待该时长再真正 `hide()` 窗口。
/// 比前端 110ms 淡出多留 15ms 余量，避免末帧被窗口隐藏截断。
const PICKER_FADE_OUT_MS: u64 = 125;

/// 渲染层 `picker_ready` 等待宿主完成 `window.show()` 的超时上限（ms）。
const PICKER_SHOWN_WAIT_MS: u64 = 30;

/// 面板是否开着（`mouse.rs` 点外收起钩子据此门禁；只读原子量）。
/// 打开序列**开始**时就置位（`show` 之前）：建窗 / 定位期间的点外点击也要
/// 能走到收起路径，不留「开着但点不掉」的窗口。
static PICKER_OPEN: AtomicBool = AtomicBool::new(false);

/// 渲染层与宿主之间「数据已渲染 ↔ 窗口已显示」握手状态。
///
/// 握手让打开时序从旧「先 show 旧画面 → 再推送新数据塌缩跳动 → 重播入场」
/// 变为「窗口隐藏时推新数据并测量布局 → show → 从 opacity 0 柔和淡入」，
/// 彻底消除侧键呼出面板时的闪烁与跳动。
///
/// 锁序纪律：仅保护本状态结构体，持锁期间**绝不**回调外部谓词或触碰 `SESSION` 锁，
/// 避免与 [`SESSION`] 产生锁序死锁。
#[derive(Debug, Default)]
struct ReadyState {
    ready_gen: u64,
    shown_gen: u64,
    wake_seq: u64,
}

struct ReadyGate {
    state: Mutex<ReadyState>,
    cv: Condvar,
}

impl ReadyGate {
    const fn new() -> Self {
        Self {
            state: Mutex::new(ReadyState {
                ready_gen: 0,
                shown_gen: 0,
                wake_seq: 0,
            }),
            cv: Condvar::new(),
        }
    }

    fn on_open_start(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.wake_seq = state.wake_seq.wrapping_add(1);
    }

    fn wake(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.wake_seq = state.wake_seq.wrapping_add(1);
        self.cv.notify_all();
    }

    fn mark_shown(&self, gen: u64) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if gen > state.shown_gen {
            state.shown_gen = gen;
        }
        self.cv.notify_all();
    }

    /// 宿主等待渲染层确认 `gen` 已就绪，或被取消 / 超时。
    fn wait_ready_or_cancelled(
        &self,
        gen: u64,
        is_cancelled: impl Fn() -> bool,
        timeout: Duration,
    ) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if is_cancelled() {
                return false;
            }
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.ready_gen >= gen {
                return true;
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let seq = state.wake_seq;
            let (next_state, wait_res) = self
                .cv
                .wait_timeout_while(state, remaining, |s| {
                    s.ready_gen < gen && s.wake_seq == seq
                })
                .unwrap_or_else(PoisonError::into_inner);
            if next_state.ready_gen >= gen {
                return true;
            }
            if wait_res.timed_out() {
                return false;
            }
        }
    }

    /// 渲染层确认 `gen` 已就绪并短等宿主完成 `show()`（若已被关闭 / 超时则立即返回）。
    fn ack_ready_and_wait_shown(
        &self,
        gen: u64,
        is_cancelled: impl Fn() -> bool,
        timeout: Duration,
    ) {
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if gen > state.ready_gen {
                state.ready_gen = gen;
            }
            self.cv.notify_all();
        }
        let deadline = Instant::now() + timeout;
        loop {
            if is_cancelled() {
                return;
            }
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.shown_gen >= gen {
                return;
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return;
            };
            let seq = state.wake_seq;
            let (next_state, wait_res) = self
                .cv
                .wait_timeout_while(state, remaining, |s| {
                    s.shown_gen < gen && s.wake_seq == seq
                })
                .unwrap_or_else(PoisonError::into_inner);
            if next_state.shown_gen >= gen || wait_res.timed_out() {
                return;
            }
        }
    }
}

static READY_GATE: ReadyGate = ReadyGate::new();

/// 面板会话状态。一把小锁罩住「开/关 + 代际 + 前台快照 + 落点」的组合变更，
/// 锁内只动字段——不碰窗口 / 磁盘 / Win32（无锁序风险）。
///
/// **代际**（`open_gen`，0 = 关闭）让跨线程收尾只作用于自己那一代：
/// `picker_insert` 的插入后收起、打开序列尾部的竞态复查都带代际，用户在
/// 插入延迟期间「点外收起 → 侧键重开」时，陈旧的收尾不会把刚重开的面板
/// 藏掉，前台快照也不会串到新一代头上（否则 Ctrl/V 会打进面板自己）。
struct PickerSession {
    open_gen: u64,
    /// 打开面板前的前台窗口（`hwnd`，Windows）；插入前还焦点用。0 = 未知。
    prev_foreground: isize,
    /// 当前正在执行插入的代际（单次在途防重入，0 = 空闲）；注入失败或关闭时释放。
    inserting_gen: u64,
    /// 最近一次打开的落点（`get_picker_data` 兜底：`picker-update` 可能
    /// 先于渲染层监听器到达——面板首开时 React 还没挂载）。
    focus: PickerFocus,
}

static SESSION: Mutex<PickerSession> = Mutex::new(PickerSession {
    open_gen: 0,
    prev_foreground: 0,
    inserting_gen: 0,
    focus: PickerFocus::Both,
});

/// 代际发号器（0 保留给「关闭」，从 1 起）。
static NEXT_GEN: AtomicU64 = AtomicU64::new(1);

/// 面板落点区（X1/X2 的 `snippets | clipboard | both`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerFocus {
    Snippets,
    Clipboard,
    Both,
}

impl PickerFocus {
    fn as_str(self) -> &'static str {
        match self {
            PickerFocus::Snippets => "snippets",
            PickerFocus::Clipboard => "clipboard",
            PickerFocus::Both => "both",
        }
    }

    fn parse(raw: &str) -> Self {
        match raw {
            "clipboard" => PickerFocus::Clipboard,
            "both" => PickerFocus::Both,
            _ => PickerFocus::Snippets,
        }
    }
}

pub(crate) fn is_open() -> bool {
    PICKER_OPEN.load(Ordering::SeqCst)
}

/// 侧键单击入口（`mouse.rs` 的串行 worker 调用）。开关语义：开着就收起，
/// 关着就贴指针弹出。`button`：1 = X1，2 = X2。
pub fn toggle<R: Runtime>(app: &AppHandle<R>, button: u8, cursor: (i32, i32)) {
    if is_open() {
        close_picker(app);
        return;
    }
    let config = app
        .try_state::<crate::state::AppState>()
        .map(|s| s.config.load())
        .unwrap_or_default();
    if !config.picker.enabled {
        return;
    }
    let action = if button == 1 {
        &config.picker.x1_action
    } else {
        &config.picker.x2_action
    };
    // 落点 `hub` 在 `mouse.rs` 就已路由到选区 hub，到不了这里；防御性返回，
    // 不能让 `parse` 的兜底把 hub 键误开成速插面板。
    if action == "hub" {
        return;
    }
    let mut focus = PickerFocus::parse(action);
    // 剪贴板采集关着时，「剪贴板」落点退到「常用词」（面板不至于打开即空）。
    if focus == PickerFocus::Clipboard && !config.picker.clipboard_enabled {
        focus = PickerFocus::Snippets;
    }
    open_picker(app, focus, cursor);
}

/// 弹出面板：登记会话代际 → 窗口隐藏态定位并推送新数据 → 等渲染层布局就绪 → 显示并交还焦点。
/// `cursor` 是钩子记录的物理像素坐标。
///
/// 只在 `mouse.rs` 的串行 worker 上调用（toggle 的 FIFO 语义靠它保证）；
/// 重活（WebView 首次建窗）已由启动预热兜底（`lib.rs`），此处只剩轻操作。
pub fn open_picker<R: Runtime>(app: &AppHandle<R>, focus: PickerFocus, cursor: (i32, i32)) {
    let (gen, initial_fg) = {
        let mut session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
        if session.open_gen != 0 {
            return;
        }
        let fg = current_foreground();
        session.open_gen = NEXT_GEN.fetch_add(1, Ordering::SeqCst);
        session.prev_foreground = fg;
        session.inserting_gen = 0;
        session.focus = focus;
        // 置位在 show 之前：建窗 / 定位期间的点外点击也要能走到收起路径。
        PICKER_OPEN.store(true, Ordering::SeqCst);
        (session.open_gen, fg)
    };

    let mut needs_fallback = false;
    let mut window = match crate::windowing::ensure_picker_window(app) {
        Some(window) => window,
        None => {
            log::warn!("picker: picker window unavailable");
            rollback_open(gen);
            crate::events::session_error(app, &json!({ "message": "快速插入面板窗口不可用。" }));
            return;
        }
    };
    // 若上次关闭未能切走前台且在淡出窗内重开，绝不把 picker 自身记为 prev_foreground。
    let picker_hwnd = window.hwnd().ok().map(|h| h.0 as isize).unwrap_or(0);
    if picker_hwnd != 0 && initial_fg == picker_hwnd {
        let mut session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
        if session.open_gen == gen && session.prev_foreground == picker_hwnd {
            session.prev_foreground = 0;
        }
    }
    // 宽度记忆：每次打开都按持久化的 `picker.panelWidth` 落位（拖拽调宽只
    // 改这一份），保证用户设置的大小一直有效。
    let width = app
        .try_state::<crate::state::AppState>()
        .map(|s| crate::config::clamp_panel_width(s.config.load().picker.panel_width))
        .unwrap_or(PICKER_WINDOW_W);
    let (px, py) = cursor;
    let anchor = (px as f64, py as f64);
    let _ = window.set_ignore_cursor_events(false);
    if prepare_picker_window(app, &window, width, anchor).is_err() {
        log::warn!("picker: prepare failed; rebuilding once and retrying");
        let Some(rebuilt) = crate::windowing::ensure_picker_window(app) else {
            rollback_open(gen);
            return;
        };
        needs_fallback = true;
        let _ = rebuilt.set_ignore_cursor_events(false);
        if prepare_picker_window(app, &rebuilt, width, anchor).is_err() {
            rollback_open(gen);
            return;
        }
        window = rebuilt;
    }

    // 窗口保持隐藏先发数据并短等渲染层就绪，消除「先亮旧画面 → 重排跳动 → 再淡入」的闪烁。
    READY_GATE.on_open_start();
    let payload = picker_payload(focus, gen);
    crate::events::picker_update(app, &payload);
    let ready_in_time = READY_GATE.wait_ready_or_cancelled(
        gen,
        || current_generation() != gen,
        Duration::from_millis(PICKER_READY_TIMEOUT_MS),
    );

    // 等待期间已被收起（点外 / Esc / 再按侧键）：立刻退出，绝不 show。
    if current_generation() != gen {
        let _ = window.hide();
        READY_GATE.mark_shown(gen);
        return;
    }

    needs_fallback = needs_fallback || !ready_in_time;
    if window.show().is_err() {
        // 极小概率竞态：窗口句柄状态异常撞上本次打开（show 落在异常之后）。
        // 重建后整套落位再试一次，仍失败才回滚放弃。
        log::warn!("picker: show failed; rebuilding once and retrying");
        let Some(rebuilt) = crate::windowing::ensure_picker_window(app) else {
            rollback_open(gen);
            READY_GATE.mark_shown(gen);
            return;
        };
        let _ = rebuilt.set_ignore_cursor_events(false);
        if prepare_picker_window(app, &rebuilt, width, anchor).is_err() || rebuilt.show().is_err() {
            rollback_open(gen);
            READY_GATE.mark_shown(gen);
            return;
        }
        // 重试成功必须换绑新句柄：旧的已销毁，后续 set_focus / 竞态复查
        // hide 拿旧句柄会静默失败（丢键盘导航、留幽灵面板）。
        window = rebuilt;
        needs_fallback = true;
        crate::events::picker_update(app, &payload);
    }
    // 键盘导航需要输入焦点（hub 是纯点击面板所以 non-focusable，这里相反）。
    let _ = window.set_focus();
    READY_GATE.mark_shown(gen);

    // 竞态复查：show 期间被收起（点外 / Esc / 插入收尾）的话把窗口藏回去，
    // PICKER_OPEN 跟随最新状态——不把「已关」的会话复活成幽灵面板。
    if current_generation() != gen {
        let _ = window.hide();
        return;
    }

    // 仅在首包等待超时（冷启动重载 / WebView2 渲染进程刚重建）或 show 重建时，
    // 700ms 后延迟补发一次，仅当代际仍匹配才发；正常热窗口已握手就绪，不再多发。
    if needs_fallback {
        let app2 = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(700)).await;
            if current_generation() == gen {
                let payload = current_payload(Some(focus));
                crate::events::picker_update(&app2, &payload);
            }
        });
    }
}

/// 渲染层完成新代际面板渲染与布局测量后的确认入口（`commands::picker_ready` 调用）。
/// 唤醒等待中的 `open_picker` 立即 `show()`，并短等 `show()` 完成再返回，
/// 使前端入场淡入严格从窗口可见起播。
pub(crate) fn ack_ready(gen: u64) {
    if gen == 0 {
        return;
    }
    let active = current_generation();
    if active != 0 && gen < active {
        return;
    }
    READY_GATE.ack_ready_and_wait_shown(
        gen,
        || {
            let cur = current_generation();
            cur == 0 || cur != gen
        },
        Duration::from_millis(PICKER_SHOWN_WAIT_MS),
    );
}

/// 定位（窗口保持隐藏，待渲染层就绪后再 show）。硬化已由 `ensure_picker_window`
/// 完成，此处不重复跑同步 COM 屏障。
fn prepare_picker_window<R: Runtime>(
    app: &AppHandle<R>,
    window: &tauri::WebviewWindow<R>,
    width: f64,
    anchor: (f64, f64),
) -> tauri::Result<()> {
    let _ = window.set_size(tauri::LogicalSize::new(width, PICKER_WINDOW_H));
    place_picker_window(app, window, anchor);
    Ok(())
}

/// 打开序列中途失败的回滚：仅当仍是本代时清会话（不误伤后来者）。
fn rollback_open(gen: u64) {
    let mut session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
    if session.open_gen == gen {
        session.open_gen = 0;
        session.prev_foreground = 0;
        session.inserting_gen = 0;
        PICKER_OPEN.store(false, Ordering::SeqCst);
    }
    drop(session);
    READY_GATE.wake();
}

/// 收起面板：柔和淡出后隐藏窗口、清会话。幂等，任意路径可调（Esc / 点外 / CloseRequested）。
pub fn close_picker<R: Runtime>(app: &AppHandle<R>) {
    close_generation(app, None);
}

/// 代际条件收起：`want = Some(gen)` 只收那一代（`picker_insert` 的插入收尾），
/// `None` 无条件收。收不动时（会话已关 / 已换代）什么都不做。
///
/// 窗口可见时先发 `picker-closing` 让渲染层柔和淡出：
/// - 立刻切 `set_ignore_cursor_events(true)`，淡出期间不挡任何鼠标点击；
/// - 仅当键盘焦点仍在面板自身时立即还给先前应用，关完立即可打字且不抢点外新焦点；
/// - `PICKER_FADE_OUT_MS` 后复查仍是关闭态才 `hide()` 并复位鼠标交互（期间若重开不误杀）。
pub(crate) fn close_generation<R: Runtime>(app: &AppHandle<R>, want: Option<u64>) {
    let (closing_gen, prev_fg) = {
        let mut session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
        if session.open_gen == 0 {
            return;
        }
        if let Some(g) = want {
            if session.open_gen != g {
                return;
            }
        }
        let closing_gen = session.open_gen;
        let prev_fg = session.prev_foreground;
        session.open_gen = 0;
        session.prev_foreground = 0;
        session.inserting_gen = 0;
        session.focus = PickerFocus::Both;
        PICKER_OPEN.store(false, Ordering::SeqCst);
        (closing_gen, prev_fg)
    };
    READY_GATE.wake();

    let Some(window) = app.get_webview_window(crate::windowing::PICKER_WINDOW_LABEL) else {
        return;
    };
    if !window.is_visible().unwrap_or(false) {
        let _ = window.hide();
        let _ = window.set_ignore_cursor_events(false);
        return;
    }

    let _ = window.set_ignore_cursor_events(true);
    restore_focus_if_picker(&window, prev_fg);
    crate::events::picker_closing(app, closing_gen);

    let app2 = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(PICKER_FADE_OUT_MS)).await;
        if current_generation() != 0 {
            return;
        }
        if let Some(win) = app2.get_webview_window(crate::windowing::PICKER_WINDOW_LABEL) {
            let _ = win.hide();
            let _ = win.set_ignore_cursor_events(false);
        }
    });
}

/// 当前会话代际（0 = 关闭）。`picker_insert` 开场快照，收尾时条件收起用。
pub(crate) fn current_generation() -> u64 {
    SESSION.lock().unwrap_or_else(PoisonError::into_inner).open_gen
}

/// 申请本代际的单次在途插入权：拒绝已关闭（`gen == 0`）、已换代与同代重入。
pub(crate) fn begin_insert(gen: u64) -> bool {
    if gen == 0 {
        return false;
    }
    let mut session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
    if session.open_gen != gen || session.inserting_gen == gen {
        return false;
    }
    session.inserting_gen = gen;
    true
}

/// 释放本代际的插入占位（还焦或注入失败时调用，保留「失败可重试」契约）。
pub(crate) fn cancel_insert(gen: u64) {
    let mut session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
    if session.open_gen == gen && session.inserting_gen == gen {
        session.inserting_gen = 0;
    }
}

/// 面板数据：落点 + 打开代际 + 常用词 + 最近剪贴板（最新在前）。命令边界/
/// 事件载荷，渲染层拿到的永远是形状正确的 JSON。`gen`（`open_gen`）让
/// 渲染层区分「面板重新弹出」（重播入场动画）与「同代内数据更新」
/// （删除 / 固定后的刷新，不重播）。
fn picker_payload(focus: PickerFocus, gen: u64) -> Value {
    let config = crate::config::ConfigStore::new().load();
    let snippets: Vec<&str> = config
        .picker
        .user_snippets
        .iter()
        .map(|s| s.as_str())
        .collect();
    let clipboard: Vec<Value> = crate::clipboard::get_entries()
        .into_iter()
        .map(|entry| {
            let name = entry.image.clone().unwrap_or_default();
            if entry.is_image() {
                let mut item = json!({
                    "text": entry.text,
                    "timestamp": entry.timestamp,
                    "kind": "image",
                    "image": name,
                    "width": entry.width,
                    "height": entry.height,
                });
                if let Some(thumb) = crate::clipboard::image_thumb_data_url(&name) {
                    item["thumb"] = json!(thumb);
                }
                item
            } else if entry.has_image() {
                // 图文双载荷（Excel / WPS 复制单元格）：正文插文本、缩略图插图片。
                let mut item = json!({
                    "text": entry.text,
                    "timestamp": entry.timestamp,
                    "kind": "both",
                    "image": name,
                    "width": entry.width,
                    "height": entry.height,
                });
                if let Some(thumb) = crate::clipboard::image_thumb_data_url(&name) {
                    item["thumb"] = json!(thumb);
                }
                item
            } else {
                json!({
                    "text": entry.text,
                    "timestamp": entry.timestamp,
                    "kind": "text",
                })
            }
        })
        .collect();
    json!({
        "focus": focus.as_str(),
        "gen": gen,
        "snippets": snippets,
        "clipboard": clipboard,
    })
}

/// 供 `commands.rs` 的 `get_picker_data` 使用（面板/设置页按需拉取；
/// `focus = None` 时取当前会话的落点）。文件 I/O 在锁外（picker_payload）。
pub(crate) fn current_payload(focus: Option<PickerFocus>) -> Value {
    let (focus, gen) = {
        let session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
        (focus.unwrap_or(session.focus), session.open_gen)
    };
    picker_payload(focus, gen)
}

/// 把面板窗口摆到锚点（指针）上：窗口左上角贴锚点，整只钳进锚点所在屏幕
/// 的工作区（[`crate::commands::OverlayFrame`]，与 hub 同一几何兜底）。
fn place_picker_window<R: Runtime>(
    app: &AppHandle<R>,
    window: &tauri::WebviewWindow<R>,
    anchor: (f64, f64),
) {
    let (cx, cy) = anchor;
    if let Some(frame) = crate::commands::OverlayFrame::resolve(app, window, cx, cy) {
        let (x, y) = frame.clamp_window(cx, cy);
        let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
    } else {
        let _ = window.set_position(tauri::PhysicalPosition::new(cx as i32, cy as i32));
    }
}

/// 拖拽调宽（渲染层 `set_picker_width`）：夹取 240–720，再按工作区右缘
/// 限宽（左上角锚定不动，放不下时宁可窄一点也不把窗口顶出屏幕），`set_size`
/// 后用当前位置重跑一次钳制。返回实际生效的逻辑宽度；持久化由命令侧
/// （`persist`）负责。
pub(crate) fn resize_picker_width<R: Runtime>(app: &AppHandle<R>, width: f64) -> f64 {
    let mut applied = crate::config::clamp_panel_width(width);
    let Some(window) = app.get_webview_window(crate::windowing::PICKER_WINDOW_LABEL) else {
        return applied;
    };
    let anchor = window
        .outer_position()
        .map(|pos| (pos.x as f64, pos.y as f64))
        .unwrap_or((0.0, 0.0));
    if let Some(frame) = crate::commands::OverlayFrame::resolve(app, &window, anchor.0, anchor.1) {
        let max_w = frame.max_width_keeping_left(anchor.0);
        if max_w.is_finite() && max_w > 0.0 {
            applied = applied.min(max_w).max(crate::config::PANEL_WIDTH_MIN);
        }
    }
    let _ = window.set_size(tauri::LogicalSize::new(applied, PICKER_WINDOW_H));
    place_picker_window(app, &window, anchor);
    applied
}

#[cfg(windows)]
pub(crate) fn current_foreground() -> isize {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    unsafe { GetForegroundWindow() as isize }
}

#[cfg(not(windows))]
pub(crate) fn current_foreground() -> isize {
    0
}

/// 插入前把焦点还给先前应用——仅当会话仍是 `gen` 那一代（拒绝 `gen == 0`；
/// 会话已被关掉 / 已换代时返回 false，绝不误伤新会话）。返回是否已确认目标
/// 窗口拿到前台且代际未漂移；瞬时失败时保留 `prev_foreground` 以便重试或 Esc 还焦。
pub(crate) fn restore_foreground_if(gen: u64) -> bool {
    if gen == 0 {
        return false;
    }
    let hwnd = {
        let session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
        if session.open_gen != gen {
            return false;
        }
        session.prev_foreground
    };
    let ok = restore_foreground_hwnd(hwnd);
    let mut session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
    if session.open_gen != gen {
        return false;
    }
    if ok && session.prev_foreground == hwnd {
        session.prev_foreground = 0;
    }
    ok
}

/// 同时把当前线程挂到「当前前台窗口线程」与「目标窗口线程」的 RAII 守卫，
/// 解除 `SetForegroundWindow` 的前台切换限制并保证任意出口都能解绑。
#[cfg(windows)]
struct ThreadInputAttach {
    our_thread: u32,
    attached_target: Option<u32>,
    attached_fg: Option<u32>,
}

#[cfg(windows)]
impl ThreadInputAttach {
    fn attach(target: windows_sys::Win32::Foundation::HWND) -> Self {
        use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, GetWindowThreadProcessId,
        };
        let our_thread = unsafe { GetCurrentThreadId() };
        let fg_thread = unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() {
                0
            } else {
                GetWindowThreadProcessId(fg, std::ptr::null_mut())
            }
        };
        let target_thread = unsafe { GetWindowThreadProcessId(target, std::ptr::null_mut()) };

        let attached_fg = if fg_thread != 0
            && fg_thread != our_thread
            && unsafe { AttachThreadInput(our_thread, fg_thread, 1) } != 0
        {
            Some(fg_thread)
        } else {
            None
        };
        let attached_target = if target_thread != 0
            && target_thread != our_thread
            && Some(target_thread) != attached_fg
            && unsafe { AttachThreadInput(our_thread, target_thread, 1) } != 0
        {
            Some(target_thread)
        } else {
            None
        };
        Self {
            our_thread,
            attached_target,
            attached_fg,
        }
    }
}

#[cfg(windows)]
impl Drop for ThreadInputAttach {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Threading::AttachThreadInput;
        unsafe {
            if let Some(tid) = self.attached_target {
                let _ = AttachThreadInput(self.our_thread, tid, 0);
            }
            if let Some(tid) = self.attached_fg {
                let _ = AttachThreadInput(self.our_thread, tid, 0);
            }
        }
    }
}

#[cfg(windows)]
fn is_foreground_hwnd(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    unsafe { GetForegroundWindow() as isize == hwnd }
}

#[cfg(windows)]
fn wait_foreground(hwnd: isize, budget_ms: u64) -> bool {
    if is_foreground_hwnd(hwnd) {
        return true;
    }
    let deadline = Instant::now() + Duration::from_millis(budget_ms);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
        if is_foreground_hwnd(hwnd) {
            return true;
        }
    }
    is_foreground_hwnd(hwnd)
}

/// `restore_foreground_if` 的无窗口句柄版（纯 Win32，测试/命令边界共用）。
/// 返回是否已确认 `hwnd` 成为前台窗口；`hwnd == 0` 或非 Windows 返回 `true`。
#[cfg(windows)]
pub(crate) fn restore_foreground_hwnd(hwnd: isize) -> bool {
    if hwnd == 0 {
        return true;
    }
    if is_foreground_hwnd(hwnd) {
        return true;
    }
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, IsIconic, IsWindow, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };
    let target = hwnd as HWND;
    unsafe {
        if IsWindow(target) == 0 {
            return false;
        }
        if IsIconic(target) != 0 {
            let _ = ShowWindow(target, SW_RESTORE);
        }
    }
    // 同时挂「当前前台线程（通常是 Tauri UI 线程）」与「目标窗口线程」解锁
    // `SetForegroundWindow`；不主动 `SetFocus(target)`，留给目标应用按
    // `WM_ACTIVATE` 自行恢复内部输入框焦点，避免抢回顶层框架。
    {
        let _attach = ThreadInputAttach::attach(target);
        unsafe {
            let _ = BringWindowToTop(target);
            let _ = SetForegroundWindow(target);
        }
    }
    if wait_foreground(hwnd, 25) {
        return true;
    }
    // 极少数情况挂队列也换不动前台（目标线程输入队列独占等）：保底敲一次 Alt
    // 解锁后再挂双线程重试并短轮询确认生效，绝不把 Ctrl/V 打进面板自己。
    log::debug!("picker: AttachThreadInput did not yield foreground; falling back to Alt tap");
    tap_alt();
    std::thread::sleep(Duration::from_millis(15));
    {
        let _attach = ThreadInputAttach::attach(target);
        unsafe {
            let _ = BringWindowToTop(target);
            let _ = SetForegroundWindow(target);
        }
    }
    if wait_foreground(hwnd, 60) {
        return true;
    }
    log::warn!("picker: failed to restore foreground window {hwnd:#x} before inject");
    false
}

/// 关闭淡出期间仅当键盘焦点仍在面板自身时立即还给先前应用：
/// 按 Esc / 再按侧键关闭后可立即在原应用打字不丢字，同时不抢走点外刚激活的其他应用焦点。
#[cfg(windows)]
fn restore_focus_if_picker<R: Runtime>(window: &tauri::WebviewWindow<R>, prev_fg: isize) {
    if prev_fg == 0 {
        return;
    }
    let picker_hwnd = window.hwnd().map(|h| h.0 as isize).unwrap_or(0);
    if picker_hwnd != 0 && current_foreground() == picker_hwnd {
        restore_foreground_hwnd(prev_fg);
    }
}

#[cfg(not(windows))]
fn restore_focus_if_picker<R: Runtime>(_window: &tauri::WebviewWindow<R>, _prev_fg: isize) {}

#[cfg(not(windows))]
pub(crate) fn restore_foreground_hwnd(_hwnd: isize) -> bool {
    true
}

/// 敲一下 Alt（按下+抬起）：`restore_foreground_hwnd` 的**保底**路径，
/// 只在 [`AttachThreadInput`] 挂队列换不动前台时才用。解锁前台切换很可靠，
/// 但 Alt 会被当时的前台应用收到（金山文档会当快捷键前缀激活菜单栏），
/// 所以主路径绝不用它。
#[cfg(windows)]
fn tap_alt() {
    use enigo::{Direction, Enigo, Key, Keyboard, Settings};
    if let Ok(mut enigo) = Enigo::new(&Settings::default()) {
        let _ = enigo.key(Key::Alt, Direction::Click);
    }
}

// ---------------------------------------------------------------------------
// 从历史学常用词候选（n-gram）
// ---------------------------------------------------------------------------

/// 2–6 字片段在历史转写中出现 ≥ `min_count` 次 → 候选（人工确认才入库）。
///
/// 中文分词不可靠，因此只做字符级 n-gram：片段必须含 CJK 字符且全部
/// 字符为字母/数字（挡掉标点夹杂的碎屑）。同一长片段覆盖的子串让位
/// （只留「极大」片段）；被已有常用词**覆盖**的片段（等于或含于其内）
/// 也不进候选——内容已经收编。纯函数，单测直调。
pub(crate) fn ngram_candidates(
    texts: &[String],
    existing: &[String],
    min_count: usize,
    max_out: usize,
) -> Vec<String> {
    use std::collections::HashMap;

    let mut counts: HashMap<String, usize> = HashMap::new();
    for text in texts {
        let chars: Vec<char> = text.chars().collect();
        for len in 2..=6 {
            if chars.len() < len {
                continue;
            }
            for window in chars.windows(len) {
                let gram: String = window.iter().collect();
                if !is_candidate_gram(&gram) {
                    continue;
                }
                *counts.entry(gram).or_insert(0) += 1;
            }
        }
    }

    let mut qualifying: Vec<(String, usize)> = counts
        .into_iter()
        .filter(|(gram, count)| {
            *count >= min_count && !existing.iter().any(|snippet| snippet.contains(gram.as_str()))
        })
        .collect();
    // 极大性：先长后短，被已留长片段覆盖的子串丢弃。
    qualifying.sort_by(|a, b| b.0.chars().count().cmp(&a.0.chars().count()));
    let mut maximal: Vec<(String, usize)> = Vec::new();
    for (gram, count) in qualifying {
        if maximal
            .iter()
            .any(|(kept, _)| kept.contains(&gram))
        {
            continue;
        }
        maximal.push((gram, count));
    }
    // 按频次降序、同频按字典序，截断到 max_out。
    maximal.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    maximal.truncate(max_out);
    maximal.into_iter().map(|(gram, _)| gram).collect()
}

/// 候选片段形状：含至少一个 CJK 字符，且全部字符字母/数字（2–6 字由
/// 调用方的窗口长度保证）。
fn is_candidate_gram(gram: &str) -> bool {
    let mut has_cjk = false;
    for ch in gram.chars() {
        if is_cjk(ch) {
            has_cjk = true;
        } else if !ch.is_alphanumeric() {
            return false;
        }
    }
    has_cjk
}

fn is_cjk(ch: char) -> bool {
    matches!(ch as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF)
}

/// 供设置页拉取候选（`picker.learnSnippets` 开着才扫描）。
pub(crate) fn learned_candidates(existing: &[String]) -> Vec<String> {
    let config = crate::config::ConfigStore::new().load();
    if !config.picker.learn_snippets {
        return Vec::new();
    }
    // 只扫语音听写原文（`source: None`），选区原文快照不当学习材料。
    let texts: Vec<String> = crate::history::HistoryManager::get_all()
        .into_iter()
        .filter(|item| item.source.is_none())
        .map(|item| item.text)
        .collect();
    ngram_candidates(&texts, existing, 3, 30)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(list: &[&str]) -> Vec<String> {
        list.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn ngram_candidates_collects_frequent_cjk_fragments() {
        // 「张伟」出现 3 次 → 候选；「李雷」只 2 次 → 不够。
        let texts = s(&[
            "张伟你好今天开会",
            "麻烦转告张伟",
            "张伟下午来",
            "李雷在吗",
            "帮我叫李雷",
        ]);
        let out = ngram_candidates(&texts, &[], 3, 30);
        assert!(out.contains(&"张伟".to_string()), "got: {out:?}");
        assert!(!out.contains(&"李雷".to_string()), "got: {out:?}");
    }

    #[test]
    fn ngram_candidates_keeps_maximal_grams_only() {
        // 「北京天气」3 次 → 它的子串「北京」「京天」… 让位。
        let texts = s(&["北京天气不错", "北京天气如何", "看北京天气"]);
        let out = ngram_candidates(&texts, &[], 3, 30);
        assert!(out.contains(&"北京天气".to_string()), "got: {out:?}");
        assert!(!out.contains(&"北京".to_string()), "got: {out:?}");
    }

    #[test]
    fn ngram_candidates_skips_existing_coverage_and_punctuation_debris() {
        // 已有常用词「张伟你好」覆盖了它的全部子串：不再进候选。
        let texts = s(&["张伟你好", "张伟你好", "张伟你好"]);
        let out = ngram_candidates(&texts, &s(&["张伟你好"]), 3, 30);
        assert!(out.is_empty(), "got: {out:?}");
        // 含标点的窗口整只拒掉；纯片段（「好的」）仍然可以进。
        let noisy = s(&["嗯……好的！", "嗯……好的！", "嗯……好的！"]);
        let out = ngram_candidates(&noisy, &[], 3, 30);
        assert_eq!(out, vec!["好的".to_string()], "got: {out:?}");
    }

    #[test]
    fn focus_parse_round_trips() {
        assert_eq!(PickerFocus::parse("snippets"), PickerFocus::Snippets);
        assert_eq!(PickerFocus::parse("clipboard"), PickerFocus::Clipboard);
        assert_eq!(PickerFocus::parse("both"), PickerFocus::Both);
        assert_eq!(PickerFocus::parse("bogus"), PickerFocus::Snippets);
    }

    #[test]
    fn ready_gate_wakes_host_and_renderer_in_order() {
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;

        let gate = Arc::new(ReadyGate::new());
        gate.on_open_start();
        let cancelled = Arc::new(AtomicBool::new(false));
        let gate_host = Arc::clone(&gate);
        let cancel_host = Arc::clone(&cancelled);
        let host = std::thread::spawn(move || {
            let ok = gate_host.wait_ready_or_cancelled(
                1,
                || cancel_host.load(Ordering::SeqCst),
                Duration::from_millis(500),
            );
            assert!(ok);
            gate_host.mark_shown(1);
        });

        // 模拟渲染层在稍晚时确认就绪并等待宿主 show() 完成。
        std::thread::sleep(Duration::from_millis(15));
        let cancel_front = Arc::clone(&cancelled);
        gate.ack_ready_and_wait_shown(
            1,
            || cancel_front.load(Ordering::SeqCst),
            Duration::from_millis(500),
        );
        host.join().unwrap();
    }

    #[test]
    fn ready_gate_returns_immediately_if_cancelled_during_wait() {
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;

        let gate = Arc::new(ReadyGate::new());
        gate.on_open_start();
        let cancelled = Arc::new(AtomicBool::new(false));

        let gate_cancel = Arc::clone(&gate);
        let cancel_flag = Arc::clone(&cancelled);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(15));
            cancel_flag.store(true, Ordering::SeqCst);
            gate_cancel.wake();
        });

        let started = Instant::now();
        let ready = gate.wait_ready_or_cancelled(
            2,
            || cancelled.load(Ordering::SeqCst),
            Duration::from_secs(2),
        );
        assert!(!ready);
        assert!(started.elapsed() < Duration::from_millis(500));
    }
}
