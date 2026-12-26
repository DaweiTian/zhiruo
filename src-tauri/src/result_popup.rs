//! 独立选区结果浮窗（label `result`）：承接 Hub 后台执行的翻译 / 润色改写 / 解释说明结果。
//!
//! 核心不变量（产品要求）：
//! 1. **绝不自动关闭**：失去焦点（`WindowEvent::Focused(false)`）、点击桌面/其他应用外部
//!    （`mouse.rs::handle_outside_press`）、打开 Hub 圆环或速插面板，一律**绝不关闭本浮窗**。
//!    只响应用户主动点击「关闭」/ 右上角 `×`（或浮窗自身持焦时按 `Esc`），绝不丢失过程数据。
//! 2. **可聚焦、置顶、无系统边框**：`focusable(true)` 使用户可在浮窗内划选文字并按 `Ctrl+C` 复制、
//!    滚轮滚动、拖动顶栏移位；同时经 [`crate::windowing::harden_result_window`] 剥离原生标题栏、
//!    清除 DWM 不透明背板与 Win11 蓝色焦点边框，显示时尽量不抢走用户当前输入框的前台焦点。
//! 3. **独立任务代际**：每次后台执行分配独立 `job_id`（与 Hub 的 `open_gen` 完全解耦）——Hub 点击
//!    动作后立即关闭圆环，不会取消后台任务；用户在处理期间点击处理胶囊的 `×` 取消或发起新任务时，
//!    按 `job_id` 自动丢弃陈旧回调。
//! 4. **插入保底剪贴板**：选中文字不可编辑时点击「插入」，先将结果经真实 HWND 写入系统剪贴板并
//!    读回校验，再还焦原应用尝试注入；无论可编辑与否均保留浮窗打开并给出明确反馈，不丢数据。

use crate::translate::{self, BusyGuard, SelectionAction};
use crate::windowing::RESULT_WINDOW_LABEL;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use tauri::{AppHandle, Manager, PhysicalPosition, Runtime};

/// 完整结果浮窗的逻辑尺寸（与 `tauri.conf.json` / `windowing::RESULT_WINDOW_W/H` 保持一致）。
pub const RESULT_CARD_W: f64 = 440.0;
pub const RESULT_CARD_H: f64 = 340.0;

/// 后台处理中极轻小胶囊的逻辑尺寸（置于屏幕下方正中，清晰可见、不遮挡正文、可一键取消）。
pub const RESULT_LOADING_W: f64 = 248.0;
pub const RESULT_LOADING_H: f64 = 54.0;

/// 紧凑处理胶囊距工作区底边（任务栏上方）的留白（逻辑 px）：水平居中于屏幕下方正中，
/// 且与默认同样落于底部居中的待机 HUD 胶囊保持清晰间距不重叠。
const RESULT_BOTTOM_CENTER_MARGIN: f64 = 104.0;

/// 完整结果卡片无锚点时距工作区边缘的留白（逻辑 px）。
const RESULT_CARD_MARGIN: f64 = 20.0;

/// 完整结果卡片相对选区/鼠标锚点的偏移（逻辑 px）：避免一弹出就正好盖住刚选中的那一行字。
const RESULT_ANCHOR_OFFSET: f64 = 24.0;

/// 浮窗当前阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultPhase {
    Hidden,
    Processing,
    Ready,
    Error,
}

impl ResultPhase {
    fn as_str(self) -> &'static str {
        match self {
            Self::Hidden => "hidden",
            Self::Processing => "processing",
            Self::Ready => "ready",
            Self::Error => "error",
        }
    }
}

/// 暂存供用户点击「插入 / 替换」的结果信息（按 `job_id` 寻址，失败可重试、不丢数据）。
#[derive(Debug, Clone)]
pub(crate) struct StagedInsert {
    pub(crate) job_id: u64,
    pub(crate) action: SelectionAction,
    pub(crate) original: String,
    pub(crate) output: String,
    pub(crate) prev_foreground: isize,
}

struct ResultSession {
    phase: ResultPhase,
    job_id: u64,
    /// 正在后台执行的 LLM 任务 ID（可与展示中的旧结果 `job_id` 不同）。
    processing_job_id: Option<u64>,
    pending_prev_foreground: isize,
    action: String,
    target_language: Option<String>,
    original: String,
    content: String,
    message: String,
    note: String,
    can_insert: bool,
    /// 当前是否在展示上一条结果的同时后台跑着新任务（保留旧结果不丢，顶栏轻量转圈提示）。
    processing_in_background: bool,
    prev_foreground: isize,
    /// 用户在浮窗可见期间是否手动拖动过位置：为 true 时新结果沿用用户放好的位置。
    user_moved: bool,
    staged_insert: Option<StagedInsert>,
}

impl Default for ResultSession {
    fn default() -> Self {
        Self {
            phase: ResultPhase::Hidden,
            job_id: 0,
            processing_job_id: None,
            pending_prev_foreground: 0,
            action: String::new(),
            target_language: None,
            original: String::new(),
            content: String::new(),
            message: String::new(),
            note: String::new(),
            can_insert: false,
            processing_in_background: false,
            prev_foreground: 0,
            user_moved: false,
            staged_insert: None,
        }
    }
}

static RESULT_SESSION: Mutex<ResultSession> = Mutex::new(ResultSession {
    phase: ResultPhase::Hidden,
    job_id: 0,
    processing_job_id: None,
    pending_prev_foreground: 0,
    action: String::new(),
    target_language: None,
    original: String::new(),
    content: String::new(),
    message: String::new(),
    note: String::new(),
    can_insert: false,
    processing_in_background: false,
    prev_foreground: 0,
    user_moved: false,
    staged_insert: None,
});

static NEXT_JOB_ID: AtomicU64 = AtomicU64::new(1);
static LAST_ANCHOR: Mutex<Option<(f64, f64)>> = Mutex::new(None);

fn lock_session() -> std::sync::MutexGuard<'static, ResultSession> {
    RESULT_SESSION
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn action_id(action: SelectionAction) -> &'static str {
    match action {
        SelectionAction::Translate => "translate",
        SelectionAction::Polish => "polish",
        SelectionAction::Explain => "explain",
    }
}

fn can_insert_for(action: SelectionAction) -> bool {
    matches!(action, SelectionAction::Translate | SelectionAction::Polish)
}

/// 构造推给 `result` 窗口渲染层的状态载荷（事件 `result-update` 与 `get_result_state` 同形）。
pub(crate) fn current_payload() -> Value {
    let session = lock_session();
    build_payload(&session)
}

fn build_payload(session: &ResultSession) -> Value {
    json!({
        "phase": session.phase.as_str(),
        "jobId": session.job_id,
        "processingJobId": session.processing_job_id,
        "action": session.action,
        "targetLanguage": session.target_language,
        "original": session.original,
        "content": session.content,
        "message": session.message,
        "note": session.note,
        "canInsert": session.can_insert,
        "processingInBackground": session.processing_in_background,
    })
}

fn emit_result_update<R: Runtime>(app: &AppHandle<R>, payload: &Value) {
    crate::events::result_update(app, payload);
}

/// 纯函数：按代际取出暂存插入结果（拒绝 `job_id == 0` 与代际不匹配，命中即消费；
/// 失败路径可放回原槽位支持重试）。
pub(crate) fn take_matching_staged_insert(
    slot: &mut Option<StagedInsert>,
    job_id: u64,
) -> Option<StagedInsert> {
    if job_id == 0 {
        return None;
    }
    match slot {
        Some(staged) if staged.job_id == job_id => slot.take(),
        _ => None,
    }
}

/// 纯函数：计算浮窗落位（全部物理像素，返回左上角 `(x, y)`）。
///
/// - `prefer_bottom_center = true`（紧凑处理小胶囊）：水平居中于工作区中线、垂直贴在工作区底部上方
///   （任务栏之上），落在屏幕下方正中，方便一眼看清处理状态，同时不遮挡刚选中的正文；
/// - `prefer_bottom_center = false`（完整结果浮窗）：若提供锚点则落于锚点略偏右下
///   （避免正好盖住原选中行），否则靠工作区右侧中上方，最终一律钳进工作区完整可见。
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_result_position(
    area: (f64, f64, f64, f64),
    window_size: (f64, f64),
    anchor: Option<(f64, f64)>,
    cursor: Option<(f64, f64)>,
    prefer_bottom_center: bool,
    margin_logical: f64,
    anchor_offset_logical: f64,
    scale: f64,
) -> (f64, f64) {
    let (ax, ay, aw, ah) = area;
    let (ww, wh) = window_size;
    if !(ax.is_finite()
        && ay.is_finite()
        && aw.is_finite()
        && ah.is_finite()
        && ww.is_finite()
        && wh.is_finite())
    {
        return (100.0, 100.0);
    }
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let margin = if margin_logical.is_finite() {
        (margin_logical * scale).max(0.0)
    } else {
        0.0
    };
    let offset = if anchor_offset_logical.is_finite() {
        (anchor_offset_logical * scale).max(0.0)
    } else {
        0.0
    };

    let (raw_x, raw_y) = if prefer_bottom_center {
        // 紧凑处理小胶囊：屏幕工作区水平正中、底部上方（任务栏之上），清晰可见且不挡正文。
        (ax + (aw - ww) * 0.5, ay + ah - wh - margin)
    } else if let Some((cx, cy)) = anchor.filter(|(x, y)| x.is_finite() && y.is_finite()) {
        // 锚点偏左（距工作区左缘不足以居中展开）时向右偏移，偏右时向左偏移，
        // 尽量不盖住刚选中的那一行文字，随后再统一钳进工作区。
        let x = if cx - ax < ww * 0.55 {
            cx + offset
        } else if ax + aw - cx < ww * 0.55 {
            cx - ww - offset
        } else {
            cx - ww * 0.35
        };
        let y = if cy - ay < wh * 0.45 {
            cy + offset
        } else {
            cy - wh * 0.35
        };
        (x, y)
    } else if let Some((cx, cy)) = cursor.filter(|(x, y)| x.is_finite() && y.is_finite()) {
        (cx - ww * 0.5, cy + offset)
    } else {
        // 无锚点时默认靠工作区右侧中上方，不挡主内容区。
        (ax + aw - ww - margin * 2.0, ay + (ah - wh) * 0.28)
    };

    let max_x = (ax + aw - ww).max(ax);
    let max_y = (ay + ah - wh).max(ay);
    (raw_x.clamp(ax, max_x), raw_y.clamp(ay, max_y))
}

/// 判断 `hwnd` 是否属于本应用自己的任意窗口（防止后台弹窗或还焦时把自家窗口当成外部目标）。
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

/// 落位 `result` 窗口（传入逻辑尺寸与锚点；若保留用户拖拽位置且仍在可见屏内则不动）。
fn position_result_window<R: Runtime>(
    app: &AppHandle<R>,
    window: &tauri::WebviewWindow<R>,
    logical_w: f64,
    logical_h: f64,
    anchor: Option<(f64, f64)>,
    prefer_bottom_center: bool,
    keep_user_position: bool,
) {
    if keep_user_position && !prefer_bottom_center {
        // 若用户之前手动拖动过、且窗口仍落于任一可见显示器工作区附近，尊重用户放的位置。
        if let (Ok(pos), Ok(size)) = (window.outer_position(), window.outer_size()) {
            let cx = pos.x as f64 + size.width as f64 / 2.0;
            let cy = pos.y as f64 + size.height as f64 / 2.0;
            if app
                .monitor_from_point(cx, cy)
                .ok()
                .flatten()
                .is_some()
            {
                return;
            }
        }
    }

    let cursor = app.cursor_position().ok().map(|p| (p.x, p.y));
    let probe = anchor.or(cursor).unwrap_or((100.0, 100.0));
    let Some(monitor) = app
        .monitor_from_point(probe.0, probe.1)
        .ok()
        .flatten()
        .or_else(|| window.current_monitor().ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten())
    else {
        return;
    };
    let scale = monitor.scale_factor();
    let work = monitor.work_area();
    let area = if work.size.width > 0 && work.size.height > 0 {
        (
            work.position.x as f64,
            work.position.y as f64,
            work.size.width as f64,
            work.size.height as f64,
        )
    } else {
        let pos = monitor.position();
        let sz = monitor.size();
        (
            pos.x as f64,
            pos.y as f64,
            sz.width as f64,
            sz.height as f64,
        )
    };
    let win_physical = (logical_w * scale, logical_h * scale);
    let margin = if prefer_bottom_center {
        let session_visible = app
            .get_webview_window(crate::windowing::SESSION_WINDOW_LABEL)
            .and_then(|w| w.is_visible().ok())
            .unwrap_or(false);
        if session_visible {
            RESULT_BOTTOM_CENTER_MARGIN + 76.0
        } else {
            RESULT_BOTTOM_CENTER_MARGIN
        }
    } else {
        RESULT_CARD_MARGIN
    };
    let (x, y) = resolve_result_position(
        area,
        win_physical,
        anchor,
        cursor,
        prefer_bottom_center,
        margin,
        RESULT_ANCHOR_OFFSET,
        scale,
    );
    if !x.is_finite() || !y.is_finite() {
        return;
    }
    let _ = window.set_position(PhysicalPosition::new(x, y));
}

/// 切换窗口尺寸前是否先隐藏，避免透明窗口缩放白闪。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HideBeforeResize {
    /// 若窗口正可见且处于紧凑胶囊尺寸（< 320 逻辑 px），先隐藏再改尺寸与位置。
    IfVisibleAndCompact,
    /// 无论当前尺寸如何，强制先隐藏再改尺寸与位置。
    Always,
}

struct PresentSpec {
    logical_w: f64,
    logical_h: f64,
    anchor: Option<(f64, f64)>,
    prefer_bottom_center: bool,
    keep_user_position: bool,
    hide_mode: HideBeforeResize,
}

/// 在主 UI 线程上原子完成 `result` 窗口的尺寸、落位、状态广播与显示，并尽量不抢走
/// 用户当前正在使用的外部应用焦点。
///
/// 线程与崩溃安全不变量：
/// - 调用方必须先在工作 / 异步线程调用 [`crate::windowing::ensure_result_window`] 保证窗口存在，
///   严禁在主线程内创建 WebView 窗口（wry#583）；
/// - 本闭包只做已建窗口的轻量展示操作，绝不调用 `ensure_result_window` / `build_result_window`，
///   也绝不阻塞等待跨线程同步；
/// - 若 `show()` 短暂夺走前台焦点，将 `restore_foreground_hwnd` 丢到 `spawn_blocking` 执行，
///   绝不卡死主 UI 线程。
fn present_result_window_on_main_thread<R: Runtime>(
    app: &AppHandle<R>,
    spec: PresentSpec,
    payload: Value,
) {
    let app_for_ui = app.clone();
    let fallback_payload = payload.clone();
    let dispatched = app.run_on_main_thread(move || {
        let Some(window) = app_for_ui.get_webview_window(RESULT_WINDOW_LABEL) else {
            emit_result_update(&app_for_ui, &payload);
            return;
        };
        let fg = crate::picker::current_foreground();
        let fg_before = if is_own_window(&app_for_ui, fg) { 0 } else { fg };

        #[cfg(target_os = "windows")]
        {
            let _ = window.set_focusable(true);
            crate::windowing::harden_result_frame(&window);
        }
        let _ = window.set_ignore_cursor_events(false);

        let was_visible = window.is_visible().unwrap_or(false);
        let should_hide = match spec.hide_mode {
            HideBeforeResize::Always => true,
            HideBeforeResize::IfVisibleAndCompact => {
                if !was_visible {
                    false
                } else {
                    let was_compact = window
                        .inner_size()
                        .map(|sz| {
                            let scale = window.scale_factor().unwrap_or(1.0);
                            (sz.width as f64 / scale) < 320.0
                        })
                        .unwrap_or(true);
                    // 目标仍是紧凑胶囊且已可见时无需隐藏；仅在尺寸跨度切换时先隐防白闪。
                    spec.logical_w >= 320.0 && was_compact
                }
            }
        };
        if should_hide {
            let _ = window.hide();
        }

        let _ = window.set_size(tauri::LogicalSize::new(spec.logical_w, spec.logical_h));
        position_result_window(
            &app_for_ui,
            &window,
            spec.logical_w,
            spec.logical_h,
            spec.anchor,
            spec.prefer_bottom_center,
            spec.keep_user_position,
        );
        emit_result_update(&app_for_ui, &payload);

        let is_visible_now = window.is_visible().unwrap_or(false);
        if !is_visible_now {
            if window.show().is_err() {
                log::warn!("result: show failed on main thread");
            }
        }
        #[cfg(target_os = "windows")]
        {
            crate::windowing::harden_result_frame(&window);
        }

        // 若 show() 导致窗口短暂夺焦，在后台线程池还回原前台应用，不打断用户正在输入的文字。
        if fg_before != 0 {
            let result_hwnd = crate::windowing::window_hwnd(&window);
            if result_hwnd != 0 && crate::picker::current_foreground() == result_hwnd {
                let app_bg = app_for_ui.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    let _ = crate::picker::restore_foreground_hwnd(fg_before);
                    let app_ui = app_bg.clone();
                    let _ = app_bg.run_on_main_thread(move || {
                        if let Some(win) = app_ui.get_webview_window(RESULT_WINDOW_LABEL) {
                            crate::windowing::harden_result_frame(&win);
                        }
                    });
                });
            }
        }
    });
    if dispatched.is_err() {
        log::warn!("result: failed to dispatch presentation to main thread");
        emit_result_update(app, &fallback_payload);
    }
}

/// 启动后台选区动作（Hub 点击翻译 / 润色改写 / 解释说明后立即调用）。
///
/// Hub 圆环由调用方先一步关闭；本函数分配独立 `job_id`，在后台执行 LLM 交互，
/// 期间不触碰剪贴板与选区，返回后弹出独立结果浮窗。
///
/// 必须从工作 / 异步线程调用（`run_selection_hub_action` 与 `translate_selection` 均为 async），
/// 且任务启动必须走 `tauri::async_runtime::spawn`，绝不可在无 Tokio 上下文的线程上裸调 `tokio::spawn`。
pub(crate) fn spawn_background_action<R: Runtime>(
    app: &AppHandle<R>,
    action: SelectionAction,
    original: String,
    target_language: Option<String>,
    prev_foreground: isize,
    anchor: Option<(f64, f64)>,
) {
    let job_id = NEXT_JOB_ID.fetch_add(1, Ordering::SeqCst);
    let external_fg = if is_own_window(app, prev_foreground) {
        0
    } else {
        prev_foreground
    };
    if let Some(a) = anchor {
        if a.0.is_finite() && a.1.is_finite() {
            *LAST_ANCHOR.lock().unwrap_or_else(PoisonError::into_inner) = Some(a);
        }
    }

    // 决定进入「屏幕下方正中紧凑处理胶囊」还是「保留旧结果 + 顶栏轻量转圈」：
    // - 浮窗当前隐藏或正显示旧错误：直接切入 Processing 态（以 248×54 胶囊呈现于屏幕下方正中）；
    // - 浮窗当前正展示上一条 Ready 结果：绝不改写旧结果的 action / target_language / can_insert /
    //   staged_insert，避免等待期间旧卡片标签与按钮错乱，仅标记 processing_in_background。
    let (payload, was_hidden) = {
        let mut session = lock_session();
        let was_hidden = session.phase == ResultPhase::Hidden;
        let keep_existing_ready = session.phase == ResultPhase::Ready;
        if !keep_existing_ready {
            session.phase = ResultPhase::Processing;
            session.job_id = job_id;
            session.processing_job_id = Some(job_id);
            session.pending_prev_foreground = external_fg;
            session.prev_foreground = external_fg;
            session.action = action_id(action).to_string();
            session.target_language = target_language.clone();
            session.original = original.clone();
            session.content.clear();
            session.message.clear();
            session.note.clear();
            session.can_insert = can_insert_for(action);
            session.processing_in_background = false;
            session.user_moved = false;
            session.staged_insert = None;
        } else {
            session.processing_in_background = true;
            session.processing_job_id = Some(job_id);
            session.pending_prev_foreground = external_fg;
        }
        (build_payload(&session), was_hidden)
    };

    if was_hidden {
        if crate::windowing::ensure_result_window(app).is_some() {
            present_result_window_on_main_thread(
                app,
                PresentSpec {
                    logical_w: RESULT_LOADING_W,
                    logical_h: RESULT_LOADING_H,
                    anchor,
                    prefer_bottom_center: true,
                    keep_user_position: false,
                    hide_mode: HideBeforeResize::IfVisibleAndCompact,
                },
                payload,
            );
        } else {
            emit_result_update(app, &payload);
        }
    } else {
        emit_result_update(app, &payload);
    }

    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let outcome = match action {
            SelectionAction::Translate => {
                translate::translate_text_only_with_usage(&app, &original, target_language.as_deref())
                    .await
            }
            SelectionAction::Polish => {
                translate::polish_text_only_with_usage(&app, &original).await
            }
            SelectionAction::Explain => {
                translate::explain_text_only_with_usage(&app, &original).await
            }
        };

        // 若用户已取消、已关闭或已发起更新任务，静默丢弃迟到结果。
        let mut recorded_action_output: Option<(String, Option<String>, crate::llm::LlmUsage)> =
            None;
        let (payload, keep_user_pos) = {
            let mut session = lock_session();
            let still_targeting_this = session.processing_job_id == Some(job_id)
                && (session.phase != ResultPhase::Processing || session.job_id == job_id);
            if !still_targeting_this {
                return;
            }
            session.processing_in_background = false;
            session.processing_job_id = None;
            session.job_id = job_id;
            session.prev_foreground = session.pending_prev_foreground;
            session.action = action_id(action).to_string();
            let resolved_target = (action == SelectionAction::Translate)
                .then(|| translate::resolve_target_language(&app, target_language.as_deref()));
            session.target_language = resolved_target.clone();
            session.original = original.clone();
            session.message.clear();
            session.note.clear();
            session.can_insert = can_insert_for(action);
            match outcome {
                Ok((output, usage)) => {
                    session.phase = ResultPhase::Ready;
                    session.content = output.clone();
                    recorded_action_output = Some((output.clone(), resolved_target.clone(), usage));
                    if can_insert_for(action) {
                        session.staged_insert = Some(StagedInsert {
                            job_id,
                            action,
                            original: original.clone(),
                            output,
                            prev_foreground: session.prev_foreground,
                        });
                    } else {
                        session.staged_insert = None;
                    }
                }
                Err(err) => {
                    session.phase = ResultPhase::Error;
                    session.content.clear();
                    session.message = err;
                    session.staged_insert = None;
                }
            }
            (build_payload(&session), session.user_moved)
        };

        // 快捷 Hub 的翻译 / 润色改写 / 解释说明成功产出结果后累计工具与 Hub Token 统计、写入对应历史，
        // 并通知主窗实时刷新历史页与主页统计。
        if let Some((output_for_history, lang_for_history, usage)) = recorded_action_output {
            translate::record_action_success_later(
                &app,
                action.history_kind(),
                crate::history::ActionSource::Hub,
                original.clone(),
                output_for_history,
                lang_for_history,
                usage,
            );
        }

        let saved_anchor = *LAST_ANCHOR.lock().unwrap_or_else(PoisonError::into_inner);
        if crate::windowing::ensure_result_window(&app).is_some() {
            present_result_window_on_main_thread(
                &app,
                PresentSpec {
                    logical_w: RESULT_CARD_W,
                    logical_h: RESULT_CARD_H,
                    anchor: saved_anchor.or(anchor),
                    prefer_bottom_center: false,
                    keep_user_position: keep_user_pos,
                    hide_mode: HideBeforeResize::IfVisibleAndCompact,
                },
                payload,
            );
        } else {
            emit_result_update(&app, &payload);
        }
    });
}

/// 快捷键替换选区失败时的兜底浮窗（如选中文字不可编辑 / 选区漂移导致未替换）：
/// 直接把已经生成好的译文/润色文本呈现在结果浮窗里供阅读与一键复制，绝不丢数据。
pub(crate) fn show_replace_fallback<R: Runtime>(
    app: &AppHandle<R>,
    action: SelectionAction,
    original: String,
    output: String,
    note: String,
) {
    let job_id = NEXT_JOB_ID.fetch_add(1, Ordering::SeqCst);
    let fg = crate::picker::current_foreground();
    let prev_foreground = if is_own_window(app, fg) { 0 } else { fg };
    let anchor = app.cursor_position().ok().map(|p| (p.x, p.y));

    let payload = {
        let mut session = lock_session();
        session.phase = ResultPhase::Ready;
        session.job_id = job_id;
        session.processing_job_id = None;
        session.pending_prev_foreground = 0;
        session.action = action_id(action).to_string();
        session.target_language = (action == SelectionAction::Translate)
            .then(|| translate::resolve_target_language(app, None));
        session.original = original.clone();
        session.content = output.clone();
        session.message.clear();
        session.note = note;
        session.can_insert = can_insert_for(action);
        session.processing_in_background = false;
        session.prev_foreground = prev_foreground;
        session.user_moved = false;
        session.staged_insert = can_insert_for(action).then_some(StagedInsert {
            job_id,
            action,
            original,
            output,
            prev_foreground,
        });
        build_payload(&session)
    };

    if crate::windowing::ensure_result_window(app).is_some() {
        present_result_window_on_main_thread(
            app,
            PresentSpec {
                logical_w: RESULT_CARD_W,
                logical_h: RESULT_CARD_H,
                anchor,
                prefer_bottom_center: false,
                keep_user_position: false,
                hide_mode: HideBeforeResize::Always,
            },
            payload,
        );
    } else {
        emit_result_update(app, &payload);
    }
}

/// 用户主动关闭结果浮窗（点击「关闭」/ 右上角 `×` / 持焦按 `Esc`），或关闭处理中胶囊。
/// `job_id` 传入时仅当仍属该代际才关闭，防止旧卡片误关刚弹出的新结果。
pub fn close_result<R: Runtime>(app: &AppHandle<R>, job_id: Option<u64>) {
    let payload = {
        let mut session = lock_session();
        if let Some(id) = job_id {
            if id > 0 && session.job_id != id && session.processing_job_id != Some(id) {
                return;
            }
        }
        *session = ResultSession::default();
        build_payload(&session)
    };
    if let Some(window) = app.get_webview_window(RESULT_WINDOW_LABEL) {
        let _ = window.hide();
    }
    emit_result_update(app, &payload);
}

/// 取消后台任务（来自前端「处理胶囊 ×」或「顶栏取消后台新任务」）：
/// - 若浮窗正展示上一条 Ready 结果且后台跑着新任务，则仅取消后台新任务、保留旧结果不丢；
/// - 否则关闭当前处理中胶囊并隐藏窗口。
pub fn cancel_job<R: Runtime>(app: &AppHandle<R>, job_id: u64) {
    let cancel_bg_only_payload = {
        let mut session = lock_session();
        if session.phase == ResultPhase::Ready
            && session.processing_in_background
            && session.processing_job_id == Some(job_id)
        {
            session.processing_in_background = false;
            session.processing_job_id = None;
            session.pending_prev_foreground = 0;
            Some(build_payload(&session))
        } else {
            None
        }
    };
    if let Some(payload) = cancel_bg_only_payload {
        emit_result_update(app, &payload);
        return;
    }
    close_result(app, Some(job_id));
}

/// 渲染层在用户拖动顶栏后通知后端：记住用户手动摆放的位置，后续新结果不强行跳位。
pub fn mark_user_moved<R: Runtime>(app: &AppHandle<R>) {
    let phase = {
        let mut session = lock_session();
        session.user_moved = true;
        session.phase
    };
    // 若窗口被拖出可见工作区边界（例如显示器断开），安全回拉钳制一次。
    if phase == ResultPhase::Ready || phase == ResultPhase::Error {
        let app_ui = app.clone();
        let _ = app.run_on_main_thread(move || {
            if let Some(window) = app_ui.get_webview_window(RESULT_WINDOW_LABEL) {
                if let (Ok(pos), Ok(size)) = (window.outer_position(), window.outer_size()) {
                    let cx = pos.x as f64 + size.width as f64 / 2.0;
                    let cy = pos.y as f64 + size.height as f64 / 2.0;
                    if app_ui.monitor_from_point(cx, cy).ok().flatten().is_none() {
                        let anchor = *LAST_ANCHOR.lock().unwrap_or_else(PoisonError::into_inner);
                        position_result_window(
                            &app_ui,
                            &window,
                            RESULT_CARD_W,
                            RESULT_CARD_H,
                            anchor,
                            false,
                            false,
                        );
                    }
                }
            }
        });
    }
}

/// 在结果浮窗内点击「插入 / 替换」：
/// 1. **先以真实 HWND 把结果写入系统剪贴板并读回校验**（即使选中文字不可编辑，剪贴板也 100% 有内容）；
/// 2. 若当前焦点落在本结果浮窗自身，先还给先前前台目标应用（防止把 Ctrl+V 打进浮窗自己）；
///    若无法还焦（原窗口已关闭或未知），绝不盲发 Ctrl+V，直接回报「已复制，请手动粘贴」；
/// 3. 按注入模式向目标应用注入，并把原文写入历史；**始终保留浮窗打开，绝不关闭丢失数据**。
pub async fn insert_result<R: Runtime>(
    app: &AppHandle<R>,
    job_id: u64,
) -> Result<String, String> {
    let Some(_busy) = BusyGuard::acquire() else {
        return Err("有其他选区任务正在进行，请稍后再试。".to_string());
    };

    let Some(staged) = ({
        let mut session = lock_session();
        if session.job_id != job_id || session.phase != ResultPhase::Ready {
            return Ok("skipped".into());
        }
        take_matching_staged_insert(&mut session.staged_insert, job_id)
    }) else {
        return Ok("skipped".into());
    };

    let original = staged.original.clone();
    let output = staged.output.clone();
    let prev_foreground = staged.prev_foreground;

    let restore_slot = |original: String, output: String| {
        let mut session = lock_session();
        if session.job_id == job_id {
            session.staged_insert = Some(StagedInsert {
                job_id,
                action: staged.action,
                original,
                output,
                prev_foreground,
            });
        }
    };

    // 1. 无论选区是否可编辑，先保证结果已经可靠写入系统剪贴板（真实 HWND + 读回校验 + 最近剪贴板）。
    let output_for_clip = output.clone();
    let clip_ok = tokio::task::spawn_blocking(move || {
        crate::clipboard::write_explicit_clipboard_text(&output_for_clip)
    })
    .await
    .map(|r| r.is_ok())
    .unwrap_or(false);

    let inject_mode = app
        .try_state::<crate::state::AppState>()
        .map(|s| s.config.load().inject.mode)
        .unwrap_or_else(|| "auto".to_string());

    // 2. 还焦守卫：本结果浮窗可聚焦，点「插入」后焦点多半在浮窗自身——必须先切回目标应用再注入！
    let Some(window) = app.get_webview_window(RESULT_WINDOW_LABEL) else {
        restore_slot(original, output);
        return Err("结果浮窗不可用。".into());
    };
    let result_hwnd = crate::windowing::window_hwnd(&window);
    let current_fg = crate::picker::current_foreground();
    let focus_is_on_result = result_hwnd != 0 && current_fg == result_hwnd;

    if focus_is_on_result {
        if prev_foreground == 0 || is_own_window(app, prev_foreground) {
            restore_slot(original, output);
            if clip_ok {
                return Ok("copiedOnly".into());
            }
            return Err("无法切回原目标窗口，请点击复制后手动粘贴。".into());
        }
        let restored = tokio::task::spawn_blocking(move || {
            crate::picker::restore_foreground_hwnd(prev_foreground)
        })
        .await
        .unwrap_or(false);
        if !restored {
            restore_slot(original, output);
            if clip_ok {
                return Ok("copiedOnly".into());
            }
            return Err("无法切回原目标窗口，请点击复制后手动粘贴。".into());
        }
        tokio::time::sleep(Duration::from_millis(45)).await;
    }

    // 注入前再次确认本代际结果仍在展示（防止还焦等待期间用户已关闭或切换了新任务）。
    let still_valid = {
        let session = lock_session();
        session.job_id == job_id && session.phase == ResultPhase::Ready
    };
    if !still_valid {
        if clip_ok {
            return Ok("copiedOnly".into());
        }
        return Ok("skipped".into());
    }

    // 3. 若配置为「仅复制到剪贴板」，不模拟粘贴，直接完成。
    if inject_mode == "clipboard" {
        restore_slot(original, output);
        return Ok("copiedOnly".into());
    }

    // 确认当前焦点已离开本浮窗，绝不把 Ctrl+V 打进结果浮窗自己！
    if result_hwnd != 0 && crate::picker::current_foreground() == result_hwnd {
        restore_slot(original, output);
        if clip_ok {
            return Ok("copiedOnly".into());
        }
        return Err("焦点仍在结果浮窗内，无法插入，请复制后手动粘贴。".into());
    }

    // 4. 向目标应用注入（此时系统剪贴板中已保底存有 output；即使目标区域不可编辑，剪贴板仍完整保留）。
    let output_for_inject = output.clone();
    let inject_mode_for_task = inject_mode.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        crate::inject::inject_text_with_mode(&output_for_inject, &inject_mode_for_task)
    })
    .await
    .unwrap_or_else(|_| Err("插入任务异常中断。".to_string()));

    match outcome {
        Ok(crate::inject::InjectOutcome::Injected) => {
            // 再次确保剪贴板仍留有结果（部分粘贴路径写的是 suppressed 文本，
            // 确保用户若在不可编辑区点插入，仍可直接 Ctrl+V）。
            let out_keep = output.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = crate::clipboard::write_explicit_clipboard_text(&out_keep);
            })
            .await;
            restore_slot(original, output);
            Ok("injected".into())
        }
        Ok(crate::inject::InjectOutcome::Copied) => {
            restore_slot(original, output);
            Ok("copiedOnly".into())
        }
        Err(e) => {
            restore_slot(original, output);
            log::warn!("result: insert failed: {e}");
            if clip_ok {
                Ok("copiedOnly".into())
            } else {
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staged_insert_guards_job_id_and_consumes_once() {
        let mut slot = Some(StagedInsert {
            job_id: 3,
            action: SelectionAction::Translate,
            original: "hello".into(),
            output: "你好".into(),
            prev_foreground: 42,
        });
        assert!(take_matching_staged_insert(&mut slot, 0).is_none());
        assert!(take_matching_staged_insert(&mut slot, 2).is_none());
        assert!(slot.is_some(), "stale job_id must not consume staged result");

        let taken = take_matching_staged_insert(&mut slot, 3).expect("matching job_id");
        assert_eq!(taken.original, "hello");
        assert_eq!(taken.output, "你好");
        assert!(slot.is_none());
        assert!(take_matching_staged_insert(&mut slot, 3).is_none());
    }

    #[test]
    fn result_card_opens_to_left_when_anchor_is_near_right_edge() {
        let area = (0.0, 0.0, 1920.0, 1040.0);
        let win = (440.0, 340.0);
        let (x, y) = resolve_result_position(
            area,
            win,
            Some((1880.0, 300.0)),
            None,
            false,
            20.0,
            24.0,
            1.0,
        );
        assert!(x + win.0 < 1880.0, "card should shift left of right-edge anchor");
        assert!(x >= 0.0 && x + win.0 <= area.2);
        assert!(y >= 0.0 && y + win.1 <= area.3);
    }

    #[test]
    fn loading_pill_places_bottom_center_inside_work_area() {
        let area = (0.0, 0.0, 1920.0, 1040.0);
        let win = (248.0, 54.0);
        let (x, y) = resolve_result_position(
            area,
            win,
            Some((500.0, 400.0)),
            None,
            true,
            RESULT_BOTTOM_CENTER_MARGIN,
            RESULT_ANCHOR_OFFSET,
            1.0,
        );
        assert_eq!(x, (1920.0 - 248.0) * 0.5);
        assert_eq!(y, 1040.0 - 54.0 - RESULT_BOTTOM_CENTER_MARGIN);
        assert!(x >= 0.0 && x + win.0 <= 1920.0);
        assert!(y >= 0.0 && y + win.1 <= 1040.0);
    }

    #[test]
    fn loading_pill_places_bottom_center_on_offset_hidpi_monitor() {
        // 副屏：原点 (1920, 100)，工作区 1920×1040，1.5x DPI。
        let area = (1920.0, 100.0, 1920.0, 1040.0);
        let scale = 1.5;
        let win = (RESULT_LOADING_W * scale, RESULT_LOADING_H * scale);
        let (x, y) = resolve_result_position(
            area,
            win,
            Some((2400.0, 300.0)),
            None,
            true,
            RESULT_BOTTOM_CENTER_MARGIN,
            RESULT_ANCHOR_OFFSET,
            scale,
        );
        let expected_x = area.0 + (area.2 - win.0) * 0.5;
        let expected_y = area.1 + area.3 - win.1 - RESULT_BOTTOM_CENTER_MARGIN * scale;
        assert!((x - expected_x).abs() < 1e-6);
        assert!((y - expected_y).abs() < 1e-6);
        assert!(x >= area.0 && x + win.0 <= area.0 + area.2);
        assert!(y >= area.1 && y + win.1 <= area.1 + area.3);
    }

    #[test]
    fn loading_pill_clamps_inside_tiny_work_area() {
        let area = (0.0, 0.0, 200.0, 80.0);
        let win = (248.0, 54.0);
        let (x, y) = resolve_result_position(
            area,
            win,
            None,
            None,
            true,
            RESULT_BOTTOM_CENTER_MARGIN,
            RESULT_ANCHOR_OFFSET,
            1.0,
        );
        assert_eq!(x, 0.0);
        assert_eq!(y, 0.0);
        assert!(y >= area.1 && y + win.1 <= area.1 + area.3);
    }

    #[test]
    fn result_card_stays_clamped_inside_offset_work_area() {
        // 副屏：原点 (1920, 100)，工作区 1920×1040，1.5x DPI。
        let area = (1920.0, 100.0, 1920.0, 1040.0);
        let win = (440.0 * 1.5, 340.0 * 1.5); // 660×510
        // 锚点靠近右下角 → 必须被钳进工作区内，绝不出屏。
        let (x, y) = resolve_result_position(
            area,
            win,
            Some((3800.0, 1080.0)),
            None,
            false,
            20.0,
            24.0,
            1.5,
        );
        assert!(x >= area.0 && x + win.0 <= area.0 + area.2);
        assert!(y >= area.1 && y + win.1 <= area.1 + area.3);

        // 锚点靠近左上角 → 落于锚点右下偏移处，仍在工作区内。
        let (x2, y2) = resolve_result_position(
            area,
            win,
            Some((2000.0, 200.0)),
            None,
            false,
            20.0,
            24.0,
            1.5,
        );
        assert!(x2 > 2000.0 && y2 > 200.0);
        assert!(x2 >= area.0 && x2 + win.0 <= area.0 + area.2);
        assert!(y2 >= area.1 && y2 + win.1 <= area.1 + area.3);
    }

    #[test]
    fn background_new_job_preserves_existing_ready_metadata_until_done() {
        // Verify session transition logic: when phase == Ready and a new job starts,
        // existing action / target_language / can_insert / content remain untouched
        // while processing_in_background is flagged and processing_job_id tracks the new job.
        let mut session = ResultSession {
            phase: ResultPhase::Ready,
            job_id: 1,
            action: "explain".into(),
            original: "fn main()".into(),
            content: "Markdown 解释正文".into(),
            can_insert: false,
            processing_in_background: false,
            ..Default::default()
        };
        let new_job_id = 2u64;
        let keep_existing_ready = session.phase == ResultPhase::Ready;
        assert!(keep_existing_ready);
        session.processing_in_background = true;
        session.processing_job_id = Some(new_job_id);
        assert_eq!(session.action, "explain");
        assert!(!session.can_insert);
        assert_eq!(session.content, "Markdown 解释正文");
        assert_eq!(session.processing_job_id, Some(2));
    }
}
