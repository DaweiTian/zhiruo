//! 选区动作编排（翻译快捷键 / 选区 hub 动作面板共用）：捕获前台应用选区 →
//! LLM 处理 → 输出（改写类模拟粘贴覆盖选区，解释类只返回文本）。
//!
//! 移植自原 Electron 蓝本 translator.ts（electron/ 已删除，此处仅保留来源说明）：
//! 用「剪贴板哨兵 + 模拟 Ctrl+C + 轮询读取」判定是否真的选中了文字；`ClipboardGuard`
//! 的 `Drop` 在**每条**退出路径（成功 / 错误提前返回 / 意外 panic 展开）恢复剪贴板
//! 原始内容，绝不把**哨兵**泄漏在剪贴板里。**替换类结果例外**：调用方在写入译文 /
//! 润色结果后调用 [`ClipboardGuard::retain_written`]，Drop 不再恢复原剪贴板——
//! 选中区域可能不可编辑（粘贴看不见效果），结果留在剪贴板供用户手动粘贴
//! （产品拍板 0.22）。快照是三态的：`Text` 恢复原文本、
//! `Empty` 恢复为空（清掉哨兵）、`Unreadable` **跳过恢复**（覆写从未快照到的内容
//! 等于毁掉用户剪贴板），只在当前内容仍是我们的哨兵/译文残留时才清理。所有失败
//! 路径都通过 `error` 事件
//! （设置窗口 SessionNotifications toast）与 HUD 胶囊 `overlay-update` 给出可见中文
//! 提示，不静默吞错。
//!
//! hub（`hub.rs`）复用本模块的捕获与粘贴原语：右键胶囊时先 `capture_selection`
//! 拿到选区文本，动作点击后走 `run_with_text` 输出；两条入口共用同一把
//! `SELECTION_BUSY` 互斥，绝不并发跑两条选区流水线。

use crate::audio::SessionStatus;
use crate::state::AppState;
use crate::{inject, llm, platform};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, Runtime};

const CLIPBOARD_SENTINEL_PREFIX: &str = "voice-key-translation-copy-sentinel";
/// 等翻译快捷键松开后再发 Ctrl+C，避免松键事件干扰前台应用的选区。
const HOTKEY_RELEASE_DELAY_MS: u64 = 150;
/// 哨兵 / 译文写入剪贴板后等它稳定，再发读取剪贴板的按键。
const CLIPBOARD_WRITE_DELAY_MS: u64 = 80;
/// 部分应用异步响应 Ctrl+C：在预算时间内轮询等待剪贴板离开哨兵值，
/// 而不是固定睡一拍后只读一次（蓝本的单次读取是超时语义的近似）。
const SELECTION_COPY_POLL_BUDGET_MS: u64 = 600;
const SELECTION_COPY_HUB_BUDGET_MS: u64 = 450;
const SELECTION_COPY_POLL_INTERVAL_MS: u64 = 25;
/// 粘贴后给 GUI 时间消费内容，再把剪贴板换回原内容。
const GUI_PASTE_SETTLE_DELAY_MS: u64 = 500;

/// 选区动作进行中标志：翻译快捷键与 hub 动作共用一把互斥，连按 / 连点只跑
/// 一条流水线。通过 [`BusyGuard`] 的 RAII 语义复位，任何 return / panic 路径
/// 都不会把标志永久卡在 true。
static SELECTION_BUSY: AtomicBool = AtomicBool::new(false);

/// 选区动作类别：决定 LLM 调用与输出方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionAction {
    /// 翻译 → 目标语言（`config.translation.target_language`），覆盖选区。
    Translate,
    /// 润色改写：同语种改写，覆盖选区。
    Polish,
    /// 解释说明：返回解释文本，不碰原文。
    Explain,
}

impl SelectionAction {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "translate" => Ok(Self::Translate),
            "polish" => Ok(Self::Polish),
            "explain" => Ok(Self::Explain),
            other => Err(format!("未知的选区动作: {other}")),
        }
    }

    /// 改写类动作覆盖选区；解释类只展示结果。
    pub fn replaces_selection(self) -> bool {
        matches!(self, Self::Translate | Self::Polish)
    }

    pub fn history_kind(self) -> crate::history::ActionHistoryKind {
        match self {
            Self::Translate => crate::history::ActionHistoryKind::Translate,
            Self::Polish => crate::history::ActionHistoryKind::Polish,
            Self::Explain => crate::history::ActionHistoryKind::Explain,
        }
    }
}

/// `SELECTION_BUSY` 状态守卫：`acquire` 成功后持有标志，`Drop` 时无条件复位。
/// `pub(crate)`：hub 动作入口与翻译快捷键入口共用同一把互斥。
pub(crate) struct BusyGuard;

impl BusyGuard {
    pub(crate) fn acquire() -> Option<Self> {
        SELECTION_BUSY
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        SELECTION_BUSY.store(false, Ordering::SeqCst);
    }
}

/// 剪贴板快照的三态：把「读取失败」与「无文本」区分开，避免 Drop 把从未快照到的
/// 内容覆写为 ""。
enum ClipboardSnapshot {
    /// 快照到了纯文本，Drop 恢复之。
    Text(String),
    /// 快照时就没有文本（空剪贴板 / 无文本格式，如纯图片——见模块头取舍），
    /// Drop 写回空字符串以清掉哨兵。
    Empty,
    /// 快照读取失败（剪贴板被占用等）：原内容未知，Drop 跳过恢复。
    Unreadable,
}

/// 剪贴板快照守卫：`capture()` 记下原始内容，`Drop` 无条件处理（成功、错误
/// 提前返回、panic 展开都会触发）。
///
/// 取舍：只快照/恢复纯文本（`arboard` 文本通道），图片 / HTML / RTF 等富格式
/// 不在恢复范围——与 `inject.rs` 注入路径的剪贴板能力一致。
pub(crate) struct ClipboardGuard {
    original: ClipboardSnapshot,
    /// 最近一次**经由本守卫**写入剪贴板的文本（哨兵 / 译文）：恢复不可用时用它
    /// 识别"当前内容是我们自己的残留"，只清理我们写过的东西。
    last_written: Option<String>,
    /// 为 true 时 Drop **不恢复**原剪贴板：替换类结果要留在剪贴板（选中区域
    /// 可能不可编辑，用户需手动粘贴）。见 [`ClipboardGuard::retain_written`]。
    retain_written: bool,
}

impl ClipboardGuard {
    pub(crate) fn capture() -> Self {
        let original = match read_clipboard_text() {
            Ok(text) if text.is_empty() => ClipboardSnapshot::Empty,
            Ok(text) => ClipboardSnapshot::Text(text),
            Err(e) => {
                log::warn!(
                    "translate: clipboard snapshot unreadable ({e}); restore will be skipped"
                );
                ClipboardSnapshot::Unreadable
            }
        };
        Self {
            original,
            last_written: None,
            retain_written: false,
        }
    }

    /// 经由守卫写剪贴板（哨兵 / 译文），让 Drop 认得我们写过的残留。
    pub(crate) fn write_owned(&mut self, text: &str) -> Result<(), String> {
        write_clipboard_text(text)?;
        self.last_written = Some(text.to_string());
        Ok(())
    }

    /// Drop 时保留本守卫写入的最后内容，**不**恢复原剪贴板：替换类动作的
    /// 译文 / 润色结果要留给用户（选中区域可能不可编辑，模拟粘贴不见效时
    /// 还能 Ctrl+V 手动粘贴）。与 [`Self::write_owned`] 连用。
    pub(crate) fn retain_written(&mut self) {
        self.retain_written = true;
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        if self.retain_written {
            // 结果留给用户：原剪贴板不恢复（含 Unreadable 的残留清理——残留
            // 此刻正是要保留的结果）。
            return;
        }
        match &self.original {
            ClipboardSnapshot::Text(text) => {
                if let Err(e) = write_clipboard_text(text) {
                    log::warn!("translate: clipboard restore failed: {e}");
                }
            }
            ClipboardSnapshot::Empty => {
                if let Err(e) = write_clipboard_text("") {
                    log::warn!("translate: clipboard clear failed: {e}");
                }
            }
            ClipboardSnapshot::Unreadable => {
                // 原内容从未快照成功，任何覆写都会毁掉未知的用户内容：跳过恢复。
                // 但我们自己的哨兵 / 译文绝不能泄漏给用户——仅当当前剪贴板内容仍
                // 是我们写入的残留时才清空。
                match read_clipboard_text() {
                    Ok(current)
                        if !current.is_empty()
                            && (current.starts_with(CLIPBOARD_SENTINEL_PREFIX)
                                || Some(&current) == self.last_written.as_ref()) =>
                    {
                        if let Err(e) = write_clipboard_text("") {
                            log::warn!("translate: clipboard residue cleanup failed: {e}");
                        }
                    }
                    Ok(_) => {
                        log::info!(
                            "translate: clipboard was unreadable at capture; skipping restore to preserve unknown content"
                        );
                    }
                    Err(e) => {
                        log::warn!(
                            "translate: clipboard unreadable at capture and at drop ({e}); skipping restore"
                        );
                    }
                }
            }
        }
    }
}

/// 读剪贴板文本。空剪贴板 / 无文本格式返回 `Ok("")`；剪贴板被占用等瞬时
/// 故障返回 `Err`，让轮询循环重试而不是误报"未选中文字"。
/// `pub(crate)`：`clipboard.rs` 的轮询降级复用同一读取口径。
pub(crate) fn read_clipboard_text() -> Result<String, String> {
    if platform::is_hyprland_session() {
        return match std::process::Command::new("wl-paste")
            .arg("--no-newline")
            .env("XDG_SESSION_TYPE", "wayland")
            .output()
        {
            // wl-paste 在选区没有文本时以非零码退出。
            Ok(out) if out.status.success() => {
                String::from_utf8(out.stdout).map_err(|e| format!("wl-paste 输出非法: {e}"))
            }
            Ok(_) => Ok(String::new()),
            Err(e) => Err(format!("wl-paste 调用失败: {e}")),
        };
    }
    let mut clipboard = arboard::Clipboard::new().map_err(|e| format!("剪贴板不可用: {e}"))?;
    match clipboard.get_text() {
        Ok(text) => Ok(text),
        // 剪贴板没有文本格式（例如纯图片）：视为空文本。
        Err(arboard::Error::ContentNotAvailable) => Ok(String::new()),
        Err(e) => Err(format!("读取剪贴板失败: {e}")),
    }
}

/// 写剪贴板文本（Hyprland 走 `wl-copy`，Windows 走带真实常驻 HWND 的 Win32 写入，
/// 其余平台走 `arboard`）。**写入前**登记自写抑制（`clipboard::mark_self_write`）
/// ——`WM_CLIPBOARDUPDATE` 是异步通知，写成功后才登记会留抢先窗口，最坏把哨兵
/// 文本记进剪贴板历史。写失败时基线偏高一格无害（下一个用户复制会正常入库）。
pub(crate) fn write_clipboard_text(text: &str) -> Result<(), String> {
    crate::clipboard::write_clipboard_text_suppressed(text)
}

/// 模拟 Ctrl+C 把选区写入剪贴板，用哨兵 + 超时轮询判定结果。
/// 哨兵经 `guard` 写入，Drop 才认得这是我们的残留。
/// `Ok(None)`：没有可用选区（哨兵未被替换，或复制到的内容为空白）。
pub(crate) async fn capture_selection(
    guard: &mut ClipboardGuard,
) -> Result<Option<String>, String> {
    capture_selection_with_budget(guard, SELECTION_COPY_POLL_BUDGET_MS).await
}

async fn capture_selection_with_budget(
    guard: &mut ClipboardGuard,
    budget_ms: u64,
) -> Result<Option<String>, String> {
    let sentinel = format!("{CLIPBOARD_SENTINEL_PREFIX}:{}", uuid::Uuid::new_v4());
    guard.write_owned(&sentinel)?;
    tokio::time::sleep(Duration::from_millis(CLIPBOARD_WRITE_DELAY_MS)).await;

    inject::simulate_copy()?;

    let deadline = Instant::now() + Duration::from_millis(budget_ms);
    let mut saw_sentinel = false;
    let mut last_read_error: Option<String> = None;
    loop {
        tokio::time::sleep(Duration::from_millis(SELECTION_COPY_POLL_INTERVAL_MS)).await;
        match read_clipboard_text() {
            // 哨兵被替换：Ctrl+C 复制到了新内容。
            Ok(current) if current != sentinel => {
                return Ok(if current.trim().is_empty() {
                    None
                } else {
                    Some(current)
                });
            }
            // 仍是哨兵：前台应用还没响应 Ctrl+C，继续等。
            Ok(_) => saw_sentinel = true,
            // 瞬时读失败（如剪贴板被占用）：预算内重试，超时后仅在从未读到过
            // 哨兵时才把读失败当错误上报。
            Err(e) => last_read_error = Some(e),
        }
        if Instant::now() >= deadline {
            return match (saw_sentinel, last_read_error) {
                (false, Some(e)) => Err(e),
                _ => Ok(None),
            };
        }
    }
}

/// 换行归一（蓝本 `normalizeClipboardText`）：选区复查时忽略 CRLF 差异。
fn normalize_line_endings(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// 语音会话是否正占用 HUD 胶囊（Recording / Processing）。
fn session_active<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.try_state::<AppState>()
        .map(|s| {
            s.session
                .lock()
                .map(|st| {
                    matches!(
                        st.status,
                        SessionStatus::Recording | SessionStatus::Processing
                    )
                })
                .unwrap_or(false)
        })
        .unwrap_or(false)
}

/// 更新 HUD 胶囊状态，除非语音会话正占用它：翻译反馈绝不能覆盖
/// recording / processing 显示。
///
/// 反馈同时点亮底部居中的 session 胶囊（`commands::session_show_for_feedback`，
/// 会话占用时自动跳过）：0.5.6 起成功 / 错误视觉只在 session 窗渲染，overlay
/// 待机胶囊不再承载会话态——不点亮 session 窗的话翻译反馈将无处显示；顺带
/// 修复了「托盘隐藏悬浮胶囊后翻译反馈不可见」的旧问题。
fn emit_overlay<R: Runtime>(app: &AppHandle<R>, payload: Value) {
    if session_active(app) {
        return;
    }
    crate::events::overlay_update(app, &payload);
    crate::commands::session_show_for_feedback(app);
}

// 翻译反馈（success / error）短暂停留后把胶囊送回待机：复用
// `commands::overlay_idle_later`（同款语义：若期间开始了新的语音会话则不动）。

/// 动作门控（每次动作前调用，早于任何剪贴板副作用）：
/// - 翻译：沿用「设置 → 翻译」开关 + LLM 连接完整性（与翻译快捷键一致）；
/// - 润色改写 / 解释说明：只查 LLM 连接完整性。
pub(crate) fn gate_action(
    config: &crate::config::AppConfig,
    action: SelectionAction,
) -> Result<(), String> {
    if action == SelectionAction::Translate && !config.translation.enabled {
        return Err("翻译功能未启用：请先在「设置 → 翻译」中开启后再使用翻译。".into());
    }
    if !llm::connection_ready(&config.llm_refine) {
        return Err("LLM 配置不完整：请先在「设置 → 智能润色」中配置 LLM 服务与 API Key。".into());
    }
    Ok(())
}

/// 翻译快捷键入口：跑完整编排，并把结果反馈到 `error` toast 与 HUD 胶囊。
/// 由 `hotkey.rs` spawn 到 async runtime 上调用（参考 PTT 松开 →
/// `stop_session_internal` 的处理方式），绝不阻塞快捷键回调。
pub async fn translate_selection<R: Runtime>(app: &AppHandle<R>) {
    // RAII guard: the flag is reset on every return / panic path.
    let Some(_busy) = BusyGuard::acquire() else {
        log::warn!("translate: selection action already in progress, ignoring trigger");
        return;
    };
    let result = run(app, SelectionAction::Translate).await;

    match result {
        Ok(translated) => {
            log::info!("translate: selection translated");
            // 与会话成功路径同款反馈（HUD success 徽标 + 译文单行预览）。
            emit_overlay(
                app,
                json!({ "status": "success", "transcript": translated }),
            );
            crate::commands::overlay_idle_later(app);
        }
        Err((message, Some((original, output)))) => {
            log::warn!("translate: {message}");
            // 选区不可编辑或已变化未能直接替换时，把已生成的译文直接呈现在独立结果浮窗，
            // 供用户阅读与一键复制，绝不丢失数据。
            crate::result_popup::show_replace_fallback(
                app,
                SelectionAction::Translate,
                original,
                output,
                message.clone(),
            );
            crate::events::session_error(app, &json!({ "message": message.clone() }));
            emit_overlay(app, json!({ "status": "error", "message": message }));
            crate::commands::overlay_idle_later_after(app, crate::commands::ERROR_FEEDBACK_MS);
        }
        Err((message, None)) => {
            log::warn!("translate: {message}");
            // 设置窗口的 SessionNotifications toast（既有 error 事件契约）。
            crate::events::session_error(app, &json!({ "message": message.clone() }));
            // 用户多半正对着别的应用：HUD 胶囊上也要有可见反馈。
            emit_overlay(app, json!({ "status": "error", "message": message }));
            // 与会话错误同款 6s 停留：选区翻译失败时用户正对着别的应用，
            // 1.2s 一闪即逝读不完（0.20 审计 medium）。
            crate::commands::overlay_idle_later_after(app, crate::commands::ERROR_FEEDBACK_MS);
        }
    }
}

/// 完整编排（翻译快捷键）：动作门控 → 捕获选区 → [`run_with_text`]。
/// 任何一步失败都带中文提示返回；若已产出译文但无法直接替换选区，附带 `(original, output)`
/// 供调用方弹出结果浮窗展示与复制。
async fn run<R: Runtime>(
    app: &AppHandle<R>,
    action: SelectionAction,
) -> Result<String, (String, Option<(String, String)>)> {
    let config = app
        .try_state::<AppState>()
        .map(|s| s.config.load())
        .unwrap_or_default();

    // 1. 功能门控：与蓝本的静默跳过不同，禁用时给出明确的去处提示。
    gate_action(&config, action).map_err(|e| (e, None))?;

    emit_overlay(
        app,
        json!({ "status": "processing", "processingStage": "translating" }),
    );

    // 2. 剪贴板快照（三态，见 ClipboardGuard）。此后的每条 return 路径都由
    //    Drop 处理剪贴板（恢复原文 / 清哨兵 / 不可读则跳过）。
    let mut guard = ClipboardGuard::capture();
    tokio::time::sleep(Duration::from_millis(HOTKEY_RELEASE_DELAY_MS)).await;

    // 3. 哨兵 + 模拟复制 + 轮询读取选区。
    let original = capture_selection(&mut guard)
        .await
        .map_err(|e| (e, None))?
        .ok_or_else(|| {
            (
                "未选中任何文字：请先选中要处理的文本，再触发快捷键。".to_string(),
                None,
            )
        })?;

    log::info!(
        "translate: captured selection ({} chars)",
        original.chars().count()
    );

    run_with_text_for_hotkey(app, action, &original, &mut guard, None).await
}

/// hub 复用的捕获入口：快照剪贴板 → 哨兵捕获选区 → 恢复剪贴板，只返回文本。
/// `Ok(None)` = 没有可用选区。调用方（`hub.rs`）持有 [`BusyGuard`]。
pub(crate) async fn capture_selection_text() -> Result<Option<String>, String> {
    let mut guard = ClipboardGuard::capture();
    let original = capture_selection_with_budget(&mut guard, SELECTION_COPY_HUB_BUDGET_MS).await?;
    Ok(original.filter(|text| !text.trim().is_empty()))
}

/// 异步记录一次成功的 AI 工具调用：先累计入 `StatsManager`（避免首启回填双计），
/// 再写入 `ActionHistoryManager`，最后通知主窗刷新历史页与主页统计。
pub(crate) fn record_action_success_later<R: Runtime>(
    app: &AppHandle<R>,
    kind: crate::history::ActionHistoryKind,
    source: crate::history::ActionSource,
    original: String,
    result: String,
    target_language: Option<String>,
    usage: llm::LlmUsage,
) {
    if original.trim().is_empty() || result.trim().is_empty() {
        return;
    }
    let kind_str = kind.as_str();
    let app_for_event = app.clone();
    tauri::async_runtime::spawn(async move {
        let orig_for_stats = original.clone();
        let res_for_stats = result.clone();
        let recorded = tokio::task::spawn_blocking(move || {
            if let Err(e) = crate::stats::StatsManager::record_action(
                kind,
                source,
                &orig_for_stats,
                &res_for_stats,
                usage,
            ) {
                log::warn!("stats: record {kind_str} action failed: {e}");
            }
            crate::history::ActionHistoryManager::add_with_meta(
                kind,
                original,
                result,
                target_language,
                Some(source),
                Some(usage.into()),
            )
        })
        .await;
        crate::events::stats_updated(&app_for_event);
        match recorded {
            Ok(Ok(_)) => {
                crate::events::action_history_updated(&app_for_event, kind_str);
            }
            Ok(Err(e)) => log::warn!("history: record {kind_str} action failed: {e}"),
            Err(e) => log::warn!("history: record {kind_str} action task failed: {e}"),
        }
    });
}

/// 同步（在 `spawn_blocking` 线程内）按顺序批量记录多条 AI 动作（供单次语音听写同时触发
/// 润色与翻译时按真实先后串行入史，避免并发 tokio::spawn 导致时间戳与展示顺序倒置）。
pub(crate) fn record_actions_sequential_later<R: Runtime>(
    app: &AppHandle<R>,
    entries: Vec<(
        crate::history::ActionHistoryKind,
        crate::history::ActionSource,
        String,
        String,
        Option<String>,
        llm::LlmUsage,
    )>,
) {
    let entries: Vec<_> = entries
        .into_iter()
        .filter(|(_, _, orig, res, _, _)| !orig.trim().is_empty() && !res.trim().is_empty())
        .collect();
    if entries.is_empty() {
        return;
    }
    let app_for_event = app.clone();
    tauri::async_runtime::spawn(async move {
        let results = tokio::task::spawn_blocking(move || {
            let mut updated_kinds: Vec<&'static str> = Vec::new();
            for (kind, source, original, result, target_language, usage) in entries {
                let kind_str = kind.as_str();
                if let Err(e) = crate::stats::StatsManager::record_action(
                    kind, source, &original, &result, usage,
                ) {
                    log::warn!("stats: record {kind_str} action failed: {e}");
                }
                match crate::history::ActionHistoryManager::add_with_meta(
                    kind,
                    original,
                    result,
                    target_language,
                    Some(source),
                    Some(usage.into()),
                ) {
                    Ok(_) => updated_kinds.push(kind_str),
                    Err(e) => log::warn!("history: record {kind_str} action failed: {e}"),
                }
            }
            updated_kinds
        })
        .await;
        crate::events::stats_updated(&app_for_event);
        if let Ok(kinds) = results {
            for kind_str in kinds {
                crate::events::action_history_updated(&app_for_event, kind_str);
            }
        }
    });
}

/// 解析翻译目标语言：优先取显式覆盖（Hub 语言选择器），否则回退配置，空值退 `"English"`。
pub(crate) fn resolve_target_language<R: Runtime>(
    app: &AppHandle<R>,
    target_language: Option<&str>,
) -> String {
    if let Some(lang) = target_language.map(str::trim).filter(|s| !s.is_empty()) {
        return lang.to_string();
    }
    let configured = app
        .try_state::<AppState>()
        .map(|s| s.config.load().translation.target_language)
        .unwrap_or_default();
    let trimmed = configured.trim();
    if trimmed.is_empty() {
        "English".to_string()
    } else {
        trimmed.to_string()
    }
}

/// 仅执行翻译并返回清洗后的译文与 Token 消耗，不改动剪贴板与选区（供 Hub 后台结果浮窗与
/// 快捷键翻译共享调用）。
pub(crate) async fn translate_text_only_with_usage<R: Runtime>(
    app: &AppHandle<R>,
    original: &str,
    target_language: Option<&str>,
) -> Result<(String, llm::LlmUsage), String> {
    let config = app
        .try_state::<AppState>()
        .map(|s| s.config.load())
        .unwrap_or_default();
    let resolved_language = resolve_target_language(app, target_language);
    let (processed, usage) =
        llm::translate_text_with_usage(original, &resolved_language, &config.llm_refine)
            .await
            .map_err(|e| format!("翻译失败：{e}"))?;
    let processed = crate::inject::strip_control_chars(&processed);
    if processed.trim().is_empty() {
        return Err("处理结果为空，未写回内容，已保留原文。".into());
    }
    Ok((processed, usage))
}

/// 仅执行润色改写并返回清洗后的文本与 Token 消耗，不改动剪贴板与选区（供 Hub 后台结果浮窗使用，
/// 即使在不可编辑区域选中文字也能安全产出、查看与复制）。
pub(crate) async fn polish_text_only_with_usage<R: Runtime>(
    app: &AppHandle<R>,
    original: &str,
) -> Result<(String, llm::LlmUsage), String> {
    let config = app
        .try_state::<AppState>()
        .map(|s| s.config.load())
        .unwrap_or_default();
    let (processed, usage) = llm::polish_text_with_usage(original, &config.llm_refine)
        .await
        .map_err(|e| format!("润色失败：{e}"))?;
    let processed = crate::inject::strip_control_chars(&processed);
    if processed.trim().is_empty() {
        return Err("处理结果为空，未写回内容，已保留原文。".into());
    }
    Ok((processed, usage))
}

/// 仅执行解释说明并返回文本与 Token 消耗，不改动剪贴板与选区（供 Hub 后台结果浮窗使用）。
pub(crate) async fn explain_text_only_with_usage<R: Runtime>(
    app: &AppHandle<R>,
    original: &str,
) -> Result<(String, llm::LlmUsage), String> {
    let config = app
        .try_state::<AppState>()
        .map(|s| s.config.load())
        .unwrap_or_default();
    let (processed, usage) = llm::explain_text_with_usage(original, &config.llm_refine)
        .await
        .map_err(|e| format!("解释失败：{e}"))?;
    if processed.trim().is_empty() {
        return Err("处理结果为空，已保留原文。".into());
    }
    Ok((processed, usage))
}

/// 翻译快捷键专用路径：执行翻译并尝试直接替换选区；若复查未通过（选中内容不可编辑或已变化）
/// 或模拟粘贴失败，通过真实 HWND 把译文可靠写入剪贴板，并把 `(original, processed)` 一并返回，
/// 让调用方弹出独立结果浮窗展示与复制，绝不丢失译文。
async fn run_with_text_for_hotkey<R: Runtime>(
    app: &AppHandle<R>,
    action: SelectionAction,
    original: &str,
    guard: &mut ClipboardGuard,
    target_language: Option<&str>,
) -> Result<String, (String, Option<(String, String)>)> {
    let config = app
        .try_state::<AppState>()
        .map(|s| s.config.load())
        .unwrap_or_default();

    let (raw_processed, usage) = match action {
        SelectionAction::Translate => {
            translate_text_only_with_usage(app, original, target_language)
                .await
                .map_err(|e| (e, None))?
        }
        SelectionAction::Polish => llm::polish_text_with_usage(original, &config.llm_refine)
            .await
            .map_err(|e| (format!("润色失败：{e}"), None))?,
        SelectionAction::Explain => llm::explain_text_with_usage(original, &config.llm_refine)
            .await
            .map_err(|e| (format!("解释失败：{e}"), None))?,
    };
    if raw_processed.trim().is_empty() {
        return Err(("处理结果为空，未写回内容，已保留原文。".into(), None));
    }

    let processed = crate::inject::strip_control_chars(&raw_processed);
    if processed.trim().is_empty() {
        return Err(("处理结果为空，未写回内容，已保留原文。".into(), None));
    }

    // 选区动作（翻译 / 润色 / 解释说明）成功产出结果后立即累计统计并写入对应动作历史，
    // 无论目标选区是否可编辑、直接替换是否成功，并通知主窗实时刷新。
    let resolved_target = (action == SelectionAction::Translate)
        .then(|| resolve_target_language(app, target_language));
    record_action_success_later(
        app,
        action.history_kind(),
        crate::history::ActionSource::Hotkey,
        original.to_string(),
        processed.clone(),
        resolved_target,
        usage,
    );

    if !action.replaces_selection() {
        return Ok(processed);
    }

    let recheck = capture_selection(guard).await;
    let matched = match &recheck {
        Ok(Some(current)) => normalize_line_endings(current) == normalize_line_endings(original),
        _ => false,
    };

    guard.retain_written();
    let processed_for_clip = processed.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let _ = crate::clipboard::write_explicit_clipboard_text(&processed_for_clip);
    })
    .await;

    if !matched {
        let hint = "结果已展示在浮窗并复制到剪贴板，可直接粘贴。";
        let msg = match recheck {
            Ok(_) => format!("选中区域不可直接替换或已变化，{hint}"),
            Err(e) => format!("复查选区失败（{e}），未直接替换；{hint}"),
        };
        return Err((msg, Some((original.to_string(), processed))));
    }

    tokio::time::sleep(Duration::from_millis(CLIPBOARD_WRITE_DELAY_MS)).await;
    if let Err(e) = inject::simulate_paste() {
        return Err((
            format!("模拟粘贴按键失败，未替换选区（结果已复制到剪贴板）：{e}"),
            Some((original.to_string(), processed)),
        ));
    }
    tokio::time::sleep(Duration::from_millis(GUI_PASTE_SETTLE_DELAY_MS)).await;

    log::info!("translate: {action:?} result pasted back into the focused app");
    Ok(processed)
}
