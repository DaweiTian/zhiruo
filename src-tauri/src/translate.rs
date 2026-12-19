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
const SELECTION_COPY_POLL_INTERVAL_MS: u64 = 50;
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

/// 写剪贴板文本（Hyprland 走 `wl-copy`，其余平台走 `arboard`）。
/// **写入前**登记自写抑制（`clipboard::mark_self_write`）——`WM_CLIPBOARDUPDATE`
/// 是异步通知，写成功后才登记会留抢先窗口，最坏把哨兵文本记进剪贴板历史。
/// 写失败时基线偏高一格无害（下一个用户复制会正常入库）。
pub(crate) fn write_clipboard_text(text: &str) -> Result<(), String> {
    crate::clipboard::mark_self_write(text);
    if platform::is_hyprland_session() {
        return inject::hyprland_set_clipboard(text);
    }
    let mut clipboard = arboard::Clipboard::new().map_err(|e| format!("剪贴板不可用: {e}"))?;
    clipboard
        .set_text(text.to_string())
        .map_err(|e| format!("写入剪贴板失败: {e}"))
}

/// 模拟 Ctrl+C 把选区写入剪贴板，用哨兵 + 超时轮询判定结果。
/// 哨兵经 `guard` 写入，Drop 才认得这是我们的残留。
/// `Ok(None)`：没有可用选区（哨兵未被替换，或复制到的内容为空白）。
pub(crate) async fn capture_selection(
    guard: &mut ClipboardGuard,
) -> Result<Option<String>, String> {
    let sentinel = format!("{CLIPBOARD_SENTINEL_PREFIX}:{}", uuid::Uuid::new_v4());
    guard.write_owned(&sentinel)?;
    tokio::time::sleep(Duration::from_millis(CLIPBOARD_WRITE_DELAY_MS)).await;

    inject::simulate_copy()?;

    let deadline = Instant::now() + Duration::from_millis(SELECTION_COPY_POLL_BUDGET_MS);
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
        Err(message) => {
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
/// 任何一步失败都带中文提示返回；剪贴板恢复由 `ClipboardGuard` 的 Drop 兜底。
async fn run<R: Runtime>(app: &AppHandle<R>, action: SelectionAction) -> Result<String, String> {
    let config = app
        .try_state::<AppState>()
        .map(|s| s.config.load())
        .unwrap_or_default();

    // 1. 功能门控：与蓝本的静默跳过不同，禁用时给出明确的去处提示。
    gate_action(&config, action)?;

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
        .await?
        .ok_or_else(|| "未选中任何文字：请先选中要处理的文本，再触发快捷键。".to_string())?;

    log::info!(
        "translate: captured selection ({} chars)",
        original.chars().count()
    );

    run_with_text(app, action, &original, &mut guard, None).await
}

/// hub 复用的捕获入口：快照剪贴板 → 哨兵捕获选区 → 恢复剪贴板，只返回文本。
/// `Ok(None)` = 没有可用选区。调用方（`hub.rs`）持有 [`BusyGuard`]。
pub(crate) async fn capture_selection_text() -> Result<Option<String>, String> {
    let mut guard = ClipboardGuard::capture();
    let original = capture_selection(&mut guard).await?;
    Ok(original.filter(|text| !text.trim().is_empty()))
}

/// 仅执行翻译并返回清洗后的译文，不改动剪贴板与选区（供 Hub 预览确认后
/// 由用户点击复制或插入，以及快捷键翻译共享调用）。
pub(crate) async fn translate_text_only<R: Runtime>(
    app: &AppHandle<R>,
    original: &str,
    target_language: Option<&str>,
) -> Result<String, String> {
    let config = app
        .try_state::<AppState>()
        .map(|s| s.config.load())
        .unwrap_or_default();
    let target_language = target_language
        .map(str::trim)
        .filter(|lang| !lang.is_empty())
        .unwrap_or_else(|| {
            if config.translation.target_language.trim().is_empty() {
                "English"
            } else {
                config.translation.target_language.trim()
            }
        });
    let processed = llm::translate_text(original, target_language, &config.llm_refine)
        .await
        .map_err(|e| format!("翻译失败：{e}"))?;
    let processed = crate::inject::strip_control_chars(&processed);
    if processed.trim().is_empty() {
        return Err("处理结果为空，未写回内容，已保留原文。".into());
    }
    Ok(processed)
}

/// 对已捕获的选区文本执行动作并输出（hub 润色 / 解释与翻译快捷键共用）：
/// LLM 处理 → 改写类粘贴覆盖选区（先复查选区未变、原文进历史）。
///
/// `guard` 由调用方持有：改写类输出要用它写入 / 恢复剪贴板；解释类不动剪贴板。
/// `target_language`：翻译目标语言覆盖（hub 语言选择器）；`None` 回退
/// `config.translation.target_language`（翻译快捷键路径）。
pub(crate) async fn run_with_text<R: Runtime>(
    app: &AppHandle<R>,
    action: SelectionAction,
    original: &str,
    guard: &mut ClipboardGuard,
    target_language: Option<&str>,
) -> Result<String, String> {
    let config = app
        .try_state::<AppState>()
        .map(|s| s.config.load())
        .unwrap_or_default();

    let processed = match action {
        SelectionAction::Translate => translate_text_only(app, original, target_language).await?,
        SelectionAction::Polish => llm::polish_text(original, &config.llm_refine)
            .await
            .map_err(|e| format!("润色失败：{e}"))?,
        SelectionAction::Explain => llm::explain_text(original, &config.llm_refine)
            .await
            .map_err(|e| format!("解释失败：{e}"))?,
    };
    if processed.trim().is_empty() {
        return Err("处理结果为空，未写回内容，已保留原文。".into());
    }

    // 解释类：只返回文本，不碰选区与剪贴板。
    if !action.replaces_selection() {
        return Ok(processed);
    }

    // 剥控制字符再写回（ESC 序列逐字键入终端是注入面，0.15 审计）。
    let processed = crate::inject::strip_control_chars(&processed);

    // 粘贴前复查选区未变（蓝本 `confirmSelectionStillMatches`）：防止 LLM
    // 往返期间焦点 / 选区漂移后把结果贴到错误位置。复查经哨兵覆盖剪贴板，
    // 结果必须在复查**之后**写回。
    let recheck = capture_selection(guard).await;
    let matched = match &recheck {
        Ok(Some(current)) => {
            normalize_line_endings(current) == normalize_line_endings(original)
        }
        _ => false,
    };

    // 替换类结果一律留在剪贴板（产品拍板 0.22）：选中区域可能不可编辑，
    // 模拟粘贴看不见效果时用户可直接 Ctrl+V 手动粘贴；此后 Drop 不再恢复
    // 原剪贴板。写入经守卫，Drop 才认得它是我们的残留。
    guard.write_owned(&processed)?;
    guard.retain_written();
    if !matched {
        let hint = "处理结果已留在剪贴板，可手动粘贴。";
        return Err(match recheck {
            Ok(_) => format!(
                "选中内容已变化或已取消，为避免误替换未写回结果，请重新选中后重试；{hint}"
            ),
            Err(e) => format!("复查选区失败（{e}），未写回结果；{hint}"),
        });
    }

    // 模拟粘贴覆盖选区 → 等 GUI 消费。失败时结果仍在剪贴板（retain_written），
    // 错误文案点明手动粘贴去处。
    tokio::time::sleep(Duration::from_millis(CLIPBOARD_WRITE_DELAY_MS)).await;
    inject::simulate_paste().map_err(|e| {
        format!("模拟粘贴按键失败，未替换选区（结果已留在剪贴板，可手动粘贴）：{e}")
    })?;
    tokio::time::sleep(Duration::from_millis(GUI_PASTE_SETTLE_DELAY_MS)).await;

    // 原文进历史（可回溯）；**粘贴成功后**再记——写史在前会在 paste 失败时
    // 留下「已替换」孤条目（0.15 审计 LOW）。写失败不阻断输出，只记日志。
    if let Err(e) = crate::history::HistoryManager::add_selection_original(original.to_string()) {
        log::warn!("translate: record selection original failed: {e}");
    }

    log::info!("translate: {action:?} result pasted back into the focused app");
    Ok(processed)
}
