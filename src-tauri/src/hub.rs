//! 选区快捷动作 hub：圆环动作面板编排（右键常驻胶囊 / 鼠标侧键唤出）。
//!
//! 手势分工：中键 / 键盘 = 语音输入（PTT）；右键常驻胶囊 = 本 hub；鼠标侧键
//! 可在设置里把落点设为「快捷 Hub」一键唤出本 hub（`picker.x1Action` /
//! `picker.x2Action` 取 `hub`，以鼠标为环心，悬浮
//! 胶囊关掉也不影响）。形态：自由悬浮 = 完整圆环均分扇区围绕锚点；贴边 =
//! 只朝屏幕内展开半环（胶囊锚点读 config `app.overlayDocked`；鼠标锚点
//! 永远完整圆环，贴边由渲染层 `edgeFromRingCenter` 兜底。扇形几何在
//! `hub-geometry.ts`）。
//!
//! 窗口定位：整只窗口钳进锚点所在屏幕的工作区（[`crate::commands::OverlayFrame`]），
//! **圆环仍锚定环心**——环心相对窗口的偏移（`ringCenter`，webview CSS px）
//! 随 `hub-update` 载荷下发，渲染层据此偏移圆环 SVG。
//!
//! 时序：唤出 → **静默捕获选区（不显示「正在读取选区…」悬窗）** → 有选区则直接弹出
//! Hub 圆环面板（ready，选区预览随行）；选区为空则只显示「当前选区没有任何内容」
//! 轻提醒悬窗 0.3s（300ms）后自动收窗（[`start_notice`]），捕获失败则提示错误后自动收窗；
//! 用户可立即重试（会话已回滚，侧键是打开而非 toggle 收起）。
//!
//! **点击动作立即关闭 Hub + 独立结果浮窗（0.25）**：用户在 Hub 点击「翻译」（选完目标语言）/
//! 「润色改写」/「解释说明」后，Hub 圆环**立即自动关闭**（不再以半透明圆环挂在屏幕上干等模型返回），
//! 后台交由 [`crate::result_popup::spawn_background_action`] 独立执行 LLM 交互，结果返回后在独立
//! 浮窗（`result` 窗口）中展示——失焦不自动关闭、点外不自动关闭，用户显式关闭才收起，绝不丢数据。
//!
//! 开关时序照 `picker.rs` 的代际纪律：打开序列由 [`OPEN_LOCK`] 串行（hub
//! 打开既走鼠标 worker spawn 又走命令，tokio 多线程会并行，不串行的话两次
//! 打开会交错 place/show、环心互相覆盖）；每次打开发代际（`SESSION`），
//! 捕获迟到结果都带代际条件，连按侧键的收起 → 重开交错不会被陈旧收尾误伤。
//!
//! 收起路径：动作点击后立即自动关闭、面板背景点击 / 右键（渲染层）、
//! 以及 Windows `mouse.rs` 全局鼠标钩子的「点外收起」（仅作用于 hub 圆环本身，
//! **绝不影响独立结果浮窗 `result`**）。
//!
//! 窗口生命周期归 `windowing`（[`windowing::ensure_hub_window`]）；本模块只做
//! 编排与 `hub-update` 事件。前置校验失败路径一律 emit 可见中文提示，不静默吞错。

use crate::translate::{self, BusyGuard, SelectionAction};
use crate::windowing::HUB_WINDOW_LABEL;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use tauri::{AppHandle, Manager, Runtime};

/// hub 窗口逻辑尺寸（正方形）：圆环面板形态（三扇区 + 浮动信息）。
pub const HUB_WINDOW_SIZE: f64 = 260.0;

/// 「当前选区没有任何内容」轻提醒停留时长（产品定的 0.3s），随后自动藏窗。
const NOTICE_EMPTY_MS: u64 = 300;

/// 捕获失败 / 选区任务占用类轻提醒停留时长（文案更长，多留半秒）。
const NOTICE_ERROR_MS: u64 = 2500;

/// 隐藏窗口推送新状态后等待渲染层确认就绪的上限（ms）：热窗口 1 帧（~10ms）即返回，
/// 保证首次 show() 直接呈现最终画面、不闪空帧也不闪旧状态。
const HUB_READY_TIMEOUT_MS: u64 = 45;

/// 环心默认值 = 窗口正中（窗口无偏移摆位时渲染层的原点约定）。
const RING_CENTER_DEFAULT: (f64, f64) = (HUB_WINDOW_SIZE / 2.0, HUB_WINDOW_SIZE / 2.0);

static HUB_OPEN: AtomicBool = AtomicBool::new(false);
static HUB_SELECTION: Mutex<Option<String>> = Mutex::new(None);
/// 环心相对 hub 窗口左上角的偏移（webview CSS px），每次 [`place_hub_window`] 落位后写入。
static HUB_RING_CENTER: Mutex<(f64, f64)> = Mutex::new(RING_CENTER_DEFAULT);
/// 最近一次落位的锚点（物理像素）：传递给结果浮窗用于舒适落位。
static HUB_ANCHOR: Mutex<Option<(f64, f64)>> = Mutex::new(None);
/// 轻提醒代际：[`start_notice`] 发号，[`open_hub`] 认领会话时加号废掉挂起的
/// 自动藏窗定时器——提醒期间侧键重开，陈旧定时器绝不把新窗口藏掉。
static NOTICE_TICK: AtomicU64 = AtomicU64::new(0);
/// 渲染就绪握手序号：每次推送可见状态（ready / empty / error）递增，前端绘制完成
/// 后经 `hub_ready(token)` 确认，唤醒隐藏待显示的 hub 窗口立即 `show()`。
static READY_SEQ: AtomicU64 = AtomicU64::new(0);
static READY_ACK: AtomicU64 = AtomicU64::new(0);
static READY_NOTIFY: std::sync::OnceLock<tokio::sync::Notify> = std::sync::OnceLock::new();
/// 最近一次推送给 hub 渲染层的状态载荷：供 `get_hub_state` 在冷启动重建窗口时兜底拉取。
static LAST_PAYLOAD: Mutex<Option<Value>> = Mutex::new(None);

fn ready_notify() -> &'static tokio::sync::Notify {
    READY_NOTIFY.get_or_init(tokio::sync::Notify::new)
}

/// hub 锚点类型：决定环心取谁、贴边半环听谁的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HubAnchor {
    /// 可见胶囊中心（物理像素）：贴边时跟随胶囊吸附边画半环。
    Capsule,
    /// 鼠标指针（物理像素）：永远完整圆环，贴边由 `edgeFromRingCenter` 兜底。
    Pointer,
}

/// hub 会话状态。一把小锁只动字段（开关 / 代际 / 锚点类型与坐标 / 前台快照），锁内不碰
/// 窗口 / 磁盘 / Win32（[`crate::picker`] 的 `PickerSession` 同一纪律）。
struct HubSession {
    open_gen: u64,
    /// 打开 hub 前的前台窗口（`hwnd`，Windows）；透传给结果浮窗的「插入 / 替换」还焦使用。
    prev_foreground: isize,
    /// 跟随胶囊吸附边（仅 [`HubAnchor::Capsule`]）；鼠标锚点恒 false。
    follow_capsule_dock: bool,
    /// 本次触发的锚点类型（捕获完成后用于落位显窗）。
    anchor_kind: HubAnchor,
    /// 本次触发的锚点物理像素坐标（None 时由 [`anchor_center`] 回退 overlay 中心）。
    anchor_point: Option<(f64, f64)>,
}

static SESSION: Mutex<HubSession> = Mutex::new(HubSession {
    open_gen: 0,
    prev_foreground: 0,
    follow_capsule_dock: true,
    anchor_kind: HubAnchor::Capsule,
    anchor_point: None,
});

/// 代际发号器（0 保留给「关闭」，从 1 起）。
static NEXT_GEN: AtomicU64 = AtomicU64::new(1);

/// 打开序列串行锁：hub 打开既走 `mouse.rs` worker spawn 又走命令（tokio
/// 多线程并行），不串行的话两次打开会交错 place/show、环心互相覆盖。
/// 锁内是「claim → 落位 → show」同步段（无 await）；收起不取这把锁——
/// 代际翻号 + 隐藏窗口即可，开序列尾部的代际复查负责收尾。
static OPEN_LOCK: Mutex<()> = Mutex::new(());

/// `hub-update` 事件载荷统一出口（hub 窗口渲染层监听）。
fn emit_hub<R: Runtime>(app: &AppHandle<R>, payload: Value) {
    crate::events::hub_update(app, &payload);
}

/// 环心偏移（webview CSS px）：渲染层偏移圆环 SVG，把圆环钉在胶囊上。
fn ring_center_json() -> Value {
    let (x, y) = *HUB_RING_CENTER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    json!({ "x": x, "y": y })
}

/// 状态载荷出口：除调用方给的字段外，**每条载荷**都补上 `dockEdge`、
/// `ringCenter`、`gen` 与 `readySeq`。返回本次载荷携带的 `readySeq`，便于调用方
/// 等待渲染层确认绘制完成后再 `show()` 窗口。
fn hub_status<R: Runtime>(app: &AppHandle<R>, status: &str, extra: Value) -> u64 {
    let gen = current_generation();
    let ready_seq = READY_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let mut payload = json!({ "status": status, "gen": gen, "readySeq": ready_seq });
    if let Some(obj) = payload.as_object_mut() {
        if let Some(extra_obj) = extra.as_object() {
            for (k, v) in extra_obj {
                obj.insert(k.clone(), v.clone());
            }
        }
        obj.insert("dockEdge".into(), dock_edge_json(app));
        obj.insert("ringCenter".into(), ring_center_json());
    }
    *LAST_PAYLOAD
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(payload.clone());
    emit_hub(app, payload);
    ready_seq
}

/// 渲染层确认 `token`（`readySeq`）对应状态已绘制完成。
pub(crate) fn ack_ready(token: u64) {
    if token == 0 {
        return;
    }
    READY_ACK.fetch_max(token, Ordering::SeqCst);
    ready_notify().notify_waiters();
}

/// 等待渲染层确认 `token` 对应状态已绘制完成，或达到超时 / 条件失效。
async fn wait_renderer_ready(token: u64, timeout_ms: u64) {
    if token == 0 || READY_ACK.load(Ordering::SeqCst) >= token {
        return;
    }
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    loop {
        let notified = ready_notify().notified();
        if READY_ACK.load(Ordering::SeqCst) >= token {
            return;
        }
        if tokio::time::timeout_at(deadline, notified).await.is_err() {
            return;
        }
    }
}

/// 清除最近一次推送的状态缓存，避免下次冷启动重建 hub 窗口时读到已过期的旧选区或旧提醒。
fn clear_last_payload() {
    *LAST_PAYLOAD
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// hub 渲染层挂载兜底拉取最近一次推送的状态（防冷启动重建窗口时丢首包）。
/// 若当前既无展开中的 Hub 会话也无活跃轻提醒，一律返回 `idle`，绝不回放历史陈旧状态。
pub(crate) fn current_payload() -> Value {
    let has_active_notice = {
        let seq = READY_SEQ.load(Ordering::SeqCst);
        seq > 0 && READY_ACK.load(Ordering::SeqCst) < seq
    };
    if is_open() || has_active_notice {
        if let Some(payload) = LAST_PAYLOAD
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        {
            return payload;
        }
    }
    json!({
        "status": "idle",
        "gen": 0,
        "dockEdge": null,
        "ringCenter": { "x": RING_CENTER_DEFAULT.0, "y": RING_CENTER_DEFAULT.1 },
        "preview": "",
        "message": "",
        "notice": false,
    })
}

fn lock_hub_selection() -> std::sync::MutexGuard<'static, Option<String>> {
    HUB_SELECTION
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// hub 当前是否开着（`mouse.rs` 点外收起钩子据此门禁；只读原子量）。
pub(crate) fn is_open() -> bool {
    HUB_OPEN.load(Ordering::SeqCst)
}

/// 当前胶囊贴边状态（`"left" | "right" | "top" | "bottom"` 或 `null`），
/// 渲染层据此决定完整圆环还是朝屏幕内的半环。仅 [`HubAnchor::Capsule`]
/// 跟随胶囊吸附边——鼠标锚点下发 `null`（完整圆环，贴近屏幕边由渲染层
/// `edgeFromRingCenter` 兜底），不然中屏鼠标弹出也会被吸附边砍成半环。
fn dock_edge_json<R: Runtime>(app: &AppHandle<R>) -> Value {
    let follow = SESSION
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .follow_capsule_dock;
    if !follow {
        return Value::Null;
    }
    app.try_state::<crate::state::AppState>()
        .map(|s| match s.config.load().app.overlay_docked {
            Some(edge) => json!(edge),
            None => Value::Null,
        })
        .unwrap_or(Value::Null)
}

/// hub 锚点：胶囊中心或鼠标指针（**物理像素**）。锚点缺失 / 非有限值时
/// 退回 overlay 窗口中心。命令边界不可信：非有限值一律丢弃，回退默认。
fn anchor_center<R: Runtime>(app: &AppHandle<R>, center: Option<(f64, f64)>) -> Option<(f64, f64)> {
    if let Some((x, y)) = center {
        if x.is_finite() && y.is_finite() {
            return Some((x, y));
        }
    }
    let overlay = app.get_webview_window(crate::windowing::OVERLAY_WINDOW_LABEL)?;
    let pos = overlay.outer_position().ok()?;
    let size = overlay.outer_size().ok()?;
    Some((
        pos.x as f64 + size.width as f64 / 2.0,
        pos.y as f64 + size.height as f64 / 2.0,
    ))
}

/// 把 hub 窗口摆到锚点上并记录环心偏移：
/// - 首选整窗钳进锚点所在屏幕的工作区（[`crate::commands::OverlayFrame`]），
///   状态文字 / 结果卡片因此永远完整可见；圆环不跟随窗口移动——环心偏移
///   （`ringCenter`）随 `hub-update` 下发，渲染层把圆环钉回胶囊中心；
/// - 找不到显示器（几何兜底失败）时退回旧行为：窗口中心压锚点，
///   环心即窗口正中（[`RING_CENTER_DEFAULT`]）。
fn place_hub_window<R: Runtime>(
    app: &AppHandle<R>,
    window: &tauri::WebviewWindow<R>,
    anchor: (f64, f64),
) {
    let (cx, cy) = anchor;
    let mut ring_center = RING_CENTER_DEFAULT;
    if let Some(frame) = crate::commands::OverlayFrame::resolve(app, window, cx, cy) {
        let (x, y) = frame.clamp_window(cx - frame.window_w / 2.0, cy - frame.window_h / 2.0);
        let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
        // 以实际落位为准（set_position 失败时窗口可能仍在旧位置），换算成
        // webview CSS px（圆环 SVG 与 `hub-geometry.ts` 同一坐标系）。
        if let Ok(pos) = window.outer_position() {
            let scale = if frame.window_scale > 0.0 {
                frame.window_scale
            } else {
                1.0
            };
            ring_center = ((cx - pos.x as f64) / scale, (cy - pos.y as f64) / scale);
        }
    } else if let Ok(size) = window.outer_size() {
        let x = cx - size.width as f64 / 2.0;
        let y = cy - size.height as f64 / 2.0;
        let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
    }
    *HUB_RING_CENTER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = ring_center;
    *HUB_ANCHOR
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((cx, cy));
}

/// 唤出入口（右键胶囊 / 鼠标侧键）：已展开则收起（toggle）；未开则**静默捕获选区**，
/// 有内容才直接弹出 Hub 圆环，无内容则显示 0.3s「当前选区没有任何内容」悬窗。
///
/// `center` = 锚点物理像素坐标（可见胶囊中心，或鼠标指针）。命令边界不可信：
/// 非有限值回退 overlay 窗口中心。`anchor` 决定贴边半环跟不跟胶囊吸附边
/// （[`HubAnchor`]）。
pub async fn open_hub<R: Runtime>(
    app: &AppHandle<R>,
    center: Option<(f64, f64)>,
    anchor: HubAnchor,
) {
    let _open = OPEN_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    // 两面板互斥（对称于 `mouse.rs` 侧键路由的互斥收起）：先收起还开着的速插面板
    // （其内部同步还焦给先前应用），再快照前台，防止把即将隐藏的 picker 记为 prev_foreground。
    crate::picker::close_picker(app);
    let initial_fg = crate::picker::current_foreground();
    let (gen, need_hide_stale_notice) = {
        let mut session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
        let visible_now = app
            .get_webview_window(HUB_WINDOW_LABEL)
            .and_then(|w| w.is_visible().ok())
            .unwrap_or(false);
        if session.open_gen != 0 && visible_now {
            drop(session);
            // 圆环已经展开在屏幕上：再次触发 = 收起（toggle，与 picker.rs 同款开关语义）。
            close_hub(app);
            return;
        }
        // 若上一次仍在静默捕获中（窗口不可见），直接换代废掉旧捕获并开启新捕获；
        // 若屏幕上只有残留的轻提醒悬窗，先加号废掉其自动隐藏定时器并立即藏窗。
        let had_stale_notice = session.open_gen == 0 && visible_now;
        session.open_gen = NEXT_GEN.fetch_add(1, Ordering::SeqCst);
        session.prev_foreground = initial_fg;
        session.follow_capsule_dock = anchor == HubAnchor::Capsule;
        session.anchor_kind = anchor;
        session.anchor_point = center.filter(|(x, y)| x.is_finite() && y.is_finite());
        // 置位在捕获之前（同 PICKER_OPEN）：捕获期间的点外点击也要能走到收起路径。
        // 加号废掉挂起的轻提醒自动藏窗定时器。
        NOTICE_TICK.fetch_add(1, Ordering::SeqCst);
        HUB_OPEN.store(true, Ordering::SeqCst);
        (session.open_gen, had_stale_notice)
    };
    *lock_hub_selection() = None;

    // 绝不把 hub / picker / result / main / overlay / session 自身记为 prev_foreground；
    // 打开 hub 绝不动结果浮窗。
    let is_own_fg = is_own_window(app, initial_fg);
    if initial_fg != 0 && is_own_fg {
        let mut session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
        if session.open_gen == gen && session.prev_foreground == initial_fg {
            session.prev_foreground = 0;
        }
    }

    // 静默捕获阶段**绝不 show 窗口**（隐藏「正在读取选区…」）；若刚有旧轻提醒残留在屏则先隐藏。
    let Some(window) = crate::windowing::ensure_hub_window(app) else {
        log::warn!("hub: hub window unavailable");
        drop(_open);
        rollback_open(gen);
        crate::events::session_error(app, &json!({ "message": "快捷动作面板窗口不可用。" }));
        return;
    };
    if need_hide_stale_notice {
        let _ = window.hide();
    }
    let _ = window.set_ignore_cursor_events(true);
    crate::windowing::harden_overlay_window(&window);
    // 打开序列到此结束：释放串行锁再进捕获 await 段。
    drop(_open);

    // 竞态复查：准备期间被收起 / 换代的话直接退出。
    if !open_still_current(&window, gen) {
        return;
    }

    // 捕获与翻译快捷键互斥：拿不到锁就明说，不排队插队。
    let Some(_busy) = BusyGuard::acquire() else {
        if current_generation() != gen {
            return;
        }
        rollback_open(gen);
        start_notice(
            app,
            center,
            "error",
            json!({ "message": "有其他选区任务正在进行，请稍后再试。" }),
            NOTICE_ERROR_MS,
        )
        .await;
        return;
    };
    // 等触发按键松开稳定后再发 Ctrl+C，避免按键事件干扰前台应用选区。
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let captured = translate::capture_selection_text().await;

    // 捕获期间可能已被收起或换代（点外收起 → 侧键重开）：丢弃迟到结果。
    if current_generation() != gen {
        return;
    }

    match captured {
        Ok(Some(text)) => {
            log::info!("hub: captured selection ({} chars)", text.chars().count());
            let preview: String = text.chars().take(80).collect();
            if !commit_selection_if(gen, Some(text)) {
                return;
            }
            show_ready_hub(app, gen, center, preview).await;
        }
        Ok(None) => {
            // 空选区不弹圆环：回滚会话（侧键可立即重试），只显示 0.3s「当前选区没有任何内容」。
            rollback_open(gen);
            start_notice(app, center, "empty", json!({}), NOTICE_EMPTY_MS).await;
        }
        Err(message) => {
            rollback_open(gen);
            start_notice(
                app,
                center,
                "error",
                json!({ "message": message }),
                NOTICE_ERROR_MS,
            )
            .await;
        }
    }
}

/// 有选区时：在隐藏态完成落位与圆环渲染，待渲染层确认就绪后直接弹出 Hub 圆环窗口。
async fn show_ready_hub<R: Runtime>(
    app: &AppHandle<R>,
    gen: u64,
    center: Option<(f64, f64)>,
    preview: String,
) {
    let Some(mut window) = crate::windowing::ensure_hub_window(app) else {
        rollback_open(gen);
        return;
    };
    prepare_hub_window(app, &window, center, false);
    // 隐藏态先推送 ready 状态，让常驻热 WebView 在显窗前就渲染好圆环与选区预览。
    let ready_seq = hub_status(app, "ready", json!({ "preview": preview }));
    wait_renderer_ready(ready_seq, HUB_READY_TIMEOUT_MS).await;

    if current_generation() != gen {
        let _ = window.hide();
        return;
    }

    if window.show().is_err() {
        log::warn!("hub: show failed; rebuilding once and retrying");
        let Some(rebuilt) = crate::windowing::ensure_hub_window(app) else {
            rollback_open(gen);
            return;
        };
        prepare_hub_window(app, &rebuilt, center, false);
        let retry_seq = hub_status(app, "ready", json!({ "preview": preview }));
        wait_renderer_ready(retry_seq, HUB_READY_TIMEOUT_MS).await;
        if current_generation() != gen {
            let _ = rebuilt.hide();
            return;
        }
        if rebuilt.show().is_err() {
            rollback_open(gen);
            return;
        }
        window = rebuilt;
    }
    // show 期间可能被点外收起 / 动作立即关闭：复查代际，已关则立刻藏回去。
    if !open_still_current(&window, gen) {
        return;
    }
}

/// 代际条件写入选区：仍属本代才写。检查与写入同锁（锁序 SESSION →
/// HUB_SELECTION 单向，全仓无反向嵌套）——极端交错下捕获迟到结果绝不
/// 灌进「收起 → 重开」后的新一代会话（动作会拿旧选区替换正文）。
fn commit_selection_if(gen: u64, text: Option<String>) -> bool {
    let session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
    if session.open_gen != gen {
        return false;
    }
    *lock_hub_selection() = text;
    true
}

/// 打开序列尾部的竞态复查：仍是本代 → 继续；已关 → 藏窗收场；已换新一代
/// （收起后立刻重开）→ 窗口归新一代所有，这里绝不动它的可见性。
fn open_still_current<R: Runtime>(window: &tauri::WebviewWindow<R>, gen: u64) -> bool {
    let open_gen = SESSION
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .open_gen;
    if open_gen == gen {
        return true;
    }
    if open_gen == 0 {
        let _ = window.hide();
    }
    false
}

/// 隐藏态准备窗口几何、鼠标穿透开关与窗口硬化（不调用 `show()`）。
fn prepare_hub_window<R: Runtime>(
    app: &AppHandle<R>,
    window: &tauri::WebviewWindow<R>,
    center: Option<(f64, f64)>,
    ignore_cursor: bool,
) {
    let _ = window.set_size(tauri::LogicalSize::new(HUB_WINDOW_SIZE, HUB_WINDOW_SIZE));
    let _ = window.set_ignore_cursor_events(ignore_cursor);
    if let Some(anchor) = anchor_center(app, center) {
        place_hub_window(app, window, anchor);
    }
    crate::windowing::harden_overlay_window(window);
}

/// 打开序列中途失败的回滚：仅当仍是本代时清会话（不误伤后来者）。
fn rollback_open(gen: u64) {
    let mut session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
    if session.open_gen == gen {
        session.open_gen = 0;
        session.prev_foreground = 0;
        session.follow_capsule_dock = true;
        session.anchor_point = None;
        HUB_OPEN.store(false, Ordering::SeqCst);
        drop(session);
        *lock_hub_selection() = None;
    }
}

/// 当前会话代际（0 = 关闭）。开序列的代际条件快照用。
fn current_generation() -> u64 {
    SESSION
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .open_gen
}

/// 轻提醒（当前选区没有任何内容 / 捕获失败 / 选区任务占用）：在隐藏态落位并推送
/// 提醒胶囊，等渲染层绘制就绪后再显窗，停留 `dwell_ms`（空选区 300ms）后自动藏窗。
/// 调用方先 [`rollback_open`] 回滚会话，所以 `is_open()` 为 false——期间侧键 /
/// 胶囊右键是重新打开（重试）而不是 toggle 收起。代际（`NOTICE_TICK`）保证
/// 「提醒期间重开」后陈旧收尾绝不干扰新会话的窗口。
async fn start_notice<R: Runtime>(
    app: &AppHandle<R>,
    center: Option<(f64, f64)>,
    status: &str,
    extra: Value,
    dwell_ms: u64,
) {
    let tick = NOTICE_TICK.fetch_add(1, Ordering::SeqCst) + 1;
    let mut payload = extra;
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("notice".into(), json!(true));
    }

    let Some(window) = crate::windowing::ensure_hub_window(app) else {
        return;
    };
    prepare_hub_window(app, &window, center, true);
    let ready_seq = hub_status(app, status, payload);
    wait_renderer_ready(ready_seq, HUB_READY_TIMEOUT_MS).await;

    if NOTICE_TICK.load(Ordering::SeqCst) != tick || is_open() {
        return;
    }
    if let Err(e) = window.show() {
        log::warn!("hub: notice show failed: {e}");
        return;
    }

    tokio::time::sleep(std::time::Duration::from_millis(dwell_ms)).await;
    // 仍是本条提醒、且没有新 hub 会话占用窗口才收。
    if NOTICE_TICK.load(Ordering::SeqCst) != tick || is_open() {
        return;
    }
    if let Some(window) = app.get_webview_window(HUB_WINDOW_LABEL) {
        if window.is_visible().unwrap_or(false) {
            if let Err(e) = window.hide() {
                log::warn!("hub: notice hide failed: {e}");
            }
        }
    }
}

fn is_own_window<R: Runtime>(app: &AppHandle<R>, hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    [
        crate::windowing::MAIN_WINDOW_LABEL,
        crate::windowing::OVERLAY_WINDOW_LABEL,
        crate::windowing::SESSION_WINDOW_LABEL,
        crate::windowing::HUB_WINDOW_LABEL,
        crate::windowing::RESULT_WINDOW_LABEL,
        crate::windowing::PICKER_WINDOW_LABEL,
    ]
    .iter()
    .any(|label| {
        app.get_webview_window(label)
            .map(|w| crate::windowing::window_hwnd(&w) == hwnd)
            .unwrap_or(false)
    })
}

/// 动作点击入口（翻译 / 润色改写 / 解释说明）：
/// 1. 前置校验（动作合法性、选区存在、翻译开关与 LLM 配置完整）；
///    校验失败时留在 Hub 原位展示错误提示（不误关、不假装执行）。
/// 2. 校验通过：**立刻关闭 Hub 圆环窗口**（不再以半透明圆环挂在屏幕上干等），
///    把原文、目标语言、先前前台窗口与锚点交给 [`crate::result_popup::spawn_background_action`]
///    在后台执行 LLM 交互，返回后弹出独立结果浮窗（失焦不自动关闭）。
///
/// `target_language`：翻译动作的目标语言（渲染层语言选择器）；`None` 或空串
/// 回退 `config.translation.target_language`。
pub fn run_hub_action<R: Runtime>(
    app: &AppHandle<R>,
    action_raw: &str,
    target_language: Option<String>,
) -> Result<(), String> {
    let gen = current_generation();
    if gen == 0 {
        return Ok(());
    }
    // 在 Hub 仍展开期间发生前置校验或并发失败时，保留圆环与选区并内联展示错误提示，
    // 避免直接切到 `status: "error"` 导致圆环与错误文字同时消失、窗口变透明卡屏。
    let emit_inline_error = |message: &str| {
        let preview: String = lock_hub_selection()
            .as_deref()
            .map(|s| s.chars().take(80).collect())
            .unwrap_or_default();
        hub_status(
            app,
            "ready",
            json!({ "preview": preview, "message": message, "notice": false }),
        );
    };

    let action = match SelectionAction::parse(action_raw) {
        Ok(action) => action,
        Err(message) => {
            emit_inline_error(&message);
            return Err(message);
        }
    };

    // 命令边界不可信：目标语言只透传进 LLM 提示词，剔控制字符 + 夹长度即可。
    let target_language = target_language
        .map(|lang| crate::inject::strip_control_chars(lang.trim()))
        .filter(|lang| !lang.is_empty())
        .map(|lang| lang.chars().take(40).collect::<String>());

    let Some(_busy) = BusyGuard::acquire() else {
        let message = "有其他选区任务正在进行，请稍后再试。".to_string();
        emit_inline_error(&message);
        return Err(message);
    };

    let original = lock_hub_selection().clone();
    let Some(original) = original else {
        // 选区在动作点击前已漂移 / 消失：与捕获空选区同款处理——不摆着一张
        // 只读圆环，回滚后显示 0.3s「当前选区没有任何内容」轻提醒，自动收窗。
        let center = {
            let session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
            session.anchor_point
        };
        if current_generation() != gen {
            return Ok(());
        }
        rollback_open(gen);
        let app_clone = app.clone();
        tauri::async_runtime::spawn(async move {
            start_notice(
                &app_clone,
                center,
                "empty",
                json!({ "message": "当前选区没有任何内容" }),
                NOTICE_EMPTY_MS,
            )
            .await;
        });
        return Ok(());
    };

    let config = app
        .try_state::<crate::state::AppState>()
        .map(|s| s.config.load())
        .unwrap_or_default();
    if let Err(message) = translate::gate_action(&config, action) {
        emit_inline_error(&message);
        return Err(message);
    }

    // 在关闭 Hub 之前快照原目标前台窗口与锚点，供结果浮窗落位与后续「插入 / 替换」还焦使用。
    let (prev_foreground, anchor) = {
        let session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
        let anchor = *HUB_ANCHOR
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (session.prev_foreground, anchor)
    };

    // 核心体验优化：点击动作后 Hub 圆环立刻自动关闭，绝不半透明挂在屏幕上等模型！
    close_hub(app);
    // 后台 LLM 调用（translate_text_only / polish_text_only / explain_text_only）
    // 完全不触碰剪贴板与选区，释放 BusyGuard 让用户在等待期间也能继续使用系统。
    drop(_busy);

    crate::result_popup::spawn_background_action(
        app,
        action,
        original,
        target_language,
        prev_foreground,
        anchor,
    );
    Ok(())
}

/// 收起 hub：隐藏窗口、清掉暂存选区。幂等，任意路径可调。
/// 绝不影响独立结果浮窗 `result`。
pub fn close_hub<R: Runtime>(app: &AppHandle<R>) {
    close_generation(app, None);
}

/// 代际条件收起（`picker.rs` 的 `close_generation` 同一纪律）：`want =
/// Some(gen)` 只收那一代，`None` 无条件收。收不动时（会话已关 / 已换代）
/// 什么都不做——陈旧收尾绝不动新一代会话。
fn close_generation<R: Runtime>(app: &AppHandle<R>, want: Option<u64>) {
    {
        let mut session = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
        if session.open_gen == 0 {
            return;
        }
        if let Some(g) = want {
            if session.open_gen != g {
                return;
            }
        }
        session.open_gen = 0;
        session.prev_foreground = 0;
        session.follow_capsule_dock = true;
        session.anchor_point = None;
        HUB_OPEN.store(false, Ordering::SeqCst);
    }
    *lock_hub_selection() = None;
    clear_last_payload();
    if let Some(window) = app.get_webview_window(HUB_WINDOW_LABEL) {
        if window.is_visible().unwrap_or(false) {
            if let Err(e) = window.hide() {
                log::warn!("hub: hide failed: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hub_action_labels_parse_all_three_actions() {
        use crate::translate::SelectionAction;
        assert_eq!(
            SelectionAction::parse("translate"),
            Ok(SelectionAction::Translate)
        );
        assert_eq!(
            SelectionAction::parse("polish"),
            Ok(SelectionAction::Polish)
        );
        assert_eq!(
            SelectionAction::parse("explain"),
            Ok(SelectionAction::Explain)
        );
        assert!(SelectionAction::parse("unknown").is_err());
    }

    #[test]
    fn hub_empty_notice_dwell_is_300ms() {
        assert_eq!(NOTICE_EMPTY_MS, 300);
    }

    #[test]
    fn ack_ready_monotonically_advances_ack_token() {
        let before = READY_ACK.load(Ordering::SeqCst);
        let target = before + 1000;
        ack_ready(target);
        assert!(READY_ACK.load(Ordering::SeqCst) >= target);
    }
}
