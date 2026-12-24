//! App configuration store (`voice-key-config.json`).
//!
//! Thread safety ([`CONFIG_LOCK`]): every read-modify-write of the config file
//! runs under one process-wide mutex, the same pattern as `stats.rs::STATS_LOCK`.
//! Concurrent writers exist: `commands::sync_overlay_visibility_flag` runs on
//! the overlay-rebuild worker thread, on tray-event threads and on the main
//! thread; `set_overlay_position` runs on renderer IPC threads. Interleaved
//! `load -> mutate -> save` cycles would silently lose each other's updates.
//!
//! Write entry points (enumerated so any new one joins the same lock):
//! * [`ConfigStore::merge`] - the only functional writer. Callers in
//!   `commands.rs`: `set_config` (and its hotkey rollback),
//!   `test_refine_connection`, `set_app_language`,
//!   `sync_overlay_visibility_flag` (overlay worker / tray / main thread) and
//!   `set_overlay_position` (both the persist and the reset branch).
//! Writes reach the file via the private [`ConfigStore::save_unlocked`]
//! primitive, always while holding the lock.
//! No other module writes `voice-key-config.json` (`fs::write` in history.rs /
//! stats.rs / asr.rs targets different files).
//!
//! Lock discipline: the mutex is only ever held around file I/O and pure JSON
//! merging - no session / stats / tray lock is taken while it is held, so no
//! lock-ordering deadlock is possible (exactly one lock, never nested).

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

/// Process-wide guard for read-modify-write cycles on the config file (see the
/// module header for the enumerated write entry points). A poisoned mutex is
/// recovered instead of panicking: the authoritative data is on disk, not in
/// the guard.
static CONFIG_LOCK: Mutex<()> = Mutex::new(());

pub const STORED_SECRET_PLACEHOLDER: &str = "••••••••••••";
pub const DEFAULT_HISTORY_RETENTION_DAYS: u32 = 90;
/// 历史保留天数上限（10 年，防止异常手工输入溢出 u64 毫秒计算）。
pub const MAX_HISTORY_RETENTION_DAYS: u32 = 3650;

/// Persisted HUD capsule position (physical desktop pixels, as captured from
/// the overlay window's `outerPosition()` after a drag). `None` means "no
/// custom position": the capsule uses the bottom-center default. Cleared by
/// `set_overlay_position` with a `null` coordinate.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OverlayPosition {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AppPreferences {
    pub language: String,
    pub auto_launch: bool,
    /// Whether the always-on HUD capsule is visible. Toggled from the tray
    /// menu ("Show floating capsule"); a hidden capsule stays hidden even when
    /// a session starts. Defaults to visible.
    #[serde(default = "default_true")]
    pub overlay_visible: bool,
    /// Last drag-and-drop position of the HUD capsule (physical pixels).
    /// `None` = bottom-center default. Written by `set_overlay_position`.
    #[serde(default)]
    pub overlay_position: Option<OverlayPosition>,
    /// Work-area edge the capsule last **docked** to via the magnetic snap
    /// (`"left"` / `"right"` / `"top"` / `"bottom"`); `None` = not docked
    /// (also written on the reset branch). Persisted together with
    /// `overlay_position` by `set_overlay_position` so a restart restores not
    /// only *where* the capsule sits but *which shape* the renderer shows
    /// there: a docked standby capsule renders compact (icon only).
    #[serde(default)]
    pub overlay_docked: Option<String>,
}

impl Default for AppPreferences {
    fn default() -> Self {
        Self {
            language: "system".into(),
            auto_launch: false,
            overlay_visible: true,
            overlay_position: None,
            overlay_docked: None,
        }
    }
}

/// Mouse-based session triggers. `middle_click_ptt` is Windows-only at the
/// implementation level (`src-tauri/src/mouse.rs`); the flag is stored on all
/// platforms so switching machines never loses the preference.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct MouseConfig {
    /// Middle mouse button acts as push-to-talk: press starts, release stops.
    /// Off by default because some apps (terminals) use middle-click to paste
    /// and the hook deliberately never swallows the click.
    pub middle_click_ptt: bool,
}

/// 快速插入面板（鼠标侧键 X1/X2 唤出）的持久化配置。
///
/// 侧键接管是 Windows-only（`mouse.rs` 的 `WH_MOUSE_LL` 钩子），配置存全
/// 平台以免换机丢偏好。动作字面量见 [`normalize_snippet_action`]；
/// `user_snippets` 是手动管理的常用词（上限 100 条 × 256 字符）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct PickerConfig {
    /// 启用侧键快速插入（关掉即完全放行 X1/X2，前进/后退恢复）。
    pub enabled: bool,
    /// X1 单击落点：`snippets` | `clipboard` | `both` | `hub`。
    pub x1_action: String,
    /// X2 单击落点：`snippets` | `clipboard` | `both` | `hub`。
    pub x2_action: String,
    /// 0.10.x 遗留的「快捷 Hub 侧键」（`none` | `x1` | `x2`）：0.11 起 `hub`
    /// 并入 x1/x2 落点字面量，本字段只作为旧配置的迁移输入
    /// （[`PickerConfig::migrate_legacy_hub_button`]，行为等价：旧路由 hub
    /// 压过落点）。加载走 [`de_lenient_hub_button`]：手改出非法值退回 `none`
    /// 而不是让整份配置反序列化失败（[`de_lenient_clipboard_limit`] 同一理由）。
    #[serde(
        default = "default_hub_button",
        deserialize_with = "de_lenient_hub_button"
    )]
    pub hub_button: String,
    /// 启用剪贴板采集（本地环形缓冲，只存文本；隐私总开关）。
    pub clipboard_enabled: bool,
    /// 剪贴板条数上限（5–100）。加载走 [`de_lenient_clipboard_limit`]：
    /// 手工编辑出非法值时退回默认而不是让整份配置反序列化失败——
    /// `load()` 的 `unwrap_or_default` 会把全部设置一起冲掉。
    #[serde(
        default = "default_clipboard_limit",
        deserialize_with = "de_lenient_clipboard_limit"
    )]
    pub clipboard_limit: u32,
    /// 自动忽略敏感剪贴板内容（系统敏感标志 + 内置高置信度密钥/私钥模式 +
    /// [`Self::clipboard_custom_keywords`] 自定义词）。默认开启；命中即不入库。
    #[serde(
        default = "default_true",
        deserialize_with = "de_lenient_clipboard_filter_sensitive"
    )]
    pub clipboard_filter_sensitive: bool,
    /// 自定义剪贴板敏感关键词（不区分大小写子串匹配；上限 100 条 × 64 字符）。
    /// 加载走 [`de_lenient_clipboard_custom_keywords`]；invoke 边界走
    /// [`normalize_clipboard_custom_keywords`]。
    #[serde(default, deserialize_with = "de_lenient_clipboard_custom_keywords")]
    pub clipboard_custom_keywords: Vec<String>,
    /// 命中敏感内容后多少秒自动清空系统剪贴板（`0` = 不清空，`5..=300` 秒）。
    /// 到期前比对剪贴板内容指纹未变才清空，绝不误清用户随后复制的普通内容。
    #[serde(
        default = "default_clipboard_clear_system_seconds",
        deserialize_with = "de_lenient_clipboard_clear_system_seconds"
    )]
    pub clipboard_clear_system_seconds: u32,
    /// 普通剪贴板历史自动过期分钟数（`0` = 永不过期，`1..=10080` 分钟 = 7 天）。
    /// 过期条目及其图片/缩略图会被自动清理。
    #[serde(
        default = "default_clipboard_ttl_minutes",
        deserialize_with = "de_lenient_clipboard_ttl_minutes"
    )]
    pub clipboard_ttl_minutes: u32,
    /// 从历史转写中学习常用词候选（只进候选列表，人工确认才入库）。
    pub learn_snippets: bool,
    /// 手动管理的常用词（`userSnippets`）。加载走 [`de_lenient_user_snippets`]：
    /// 手工编辑出非法条目时丢弃坏元素而不是让整份配置反序列化失败
    /// （[`de_lenient_clipboard_limit`] 同一理由——`load()` 的整体回退会清掉
    /// API key 等一切设置）。invoke 边界的严格校验在 [`normalize_user_snippets`]。
    #[serde(default, deserialize_with = "de_lenient_user_snippets")]
    pub user_snippets: Vec<String>,
    /// 面板窗口的逻辑宽度（拖右缘把手调整，[`clamp_panel_width`] 夹取
    /// 240–720）。加载走 [`de_lenient_panel_width`]：手改非法值退回默认宽
    /// 而不是让整份配置反序列化失败（[`de_lenient_clipboard_limit`] 同一
    /// 理由）。
    #[serde(
        default = "default_panel_width",
        deserialize_with = "de_lenient_panel_width"
    )]
    pub panel_width: f64,
}

impl Default for PickerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            x1_action: "snippets".into(),
            x2_action: "clipboard".into(),
            hub_button: default_hub_button(),
            clipboard_enabled: true,
            clipboard_limit: default_clipboard_limit(),
            clipboard_filter_sensitive: default_true(),
            clipboard_custom_keywords: Vec::new(),
            clipboard_clear_system_seconds: default_clipboard_clear_system_seconds(),
            clipboard_ttl_minutes: default_clipboard_ttl_minutes(),
            learn_snippets: true,
            user_snippets: Vec::new(),
            panel_width: default_panel_width(),
        }
    }
}

fn default_clipboard_limit() -> u32 {
    30
}

fn default_clipboard_clear_system_seconds() -> u32 {
    30
}

fn default_clipboard_ttl_minutes() -> u32 {
    0
}

/// 面板宽度的合法区间（逻辑 px）：太窄挤不下正文，太宽失了「速插」形态。
pub const PANEL_WIDTH_MIN: f64 = 240.0;
pub const PANEL_WIDTH_MAX: f64 = 720.0;

fn default_panel_width() -> f64 {
    crate::picker::PICKER_WINDOW_W
}

/// 夹取面板宽度到 [`PANEL_WIDTH_MIN`]..=[PANEL_WIDTH_MAX`]（取整）；非有限
/// 值退回默认宽。拖拽调宽、打开应用与 merge 三处共用同一口径。
pub fn clamp_panel_width(width: f64) -> f64 {
    if width.is_finite() {
        width.round().clamp(PANEL_WIDTH_MIN, PANEL_WIDTH_MAX)
    } else {
        default_panel_width()
    }
}

fn default_hub_button() -> String {
    "none".into()
}

impl PickerConfig {
    /// 落点字面量里 `hub` 的钩子侧键掩码：bit0 = X1，bit1 = X2（0 = 无）。
    /// `snippets` / `clipboard` / `both` 走速插面板，不置位。
    pub fn hub_button_mask(&self) -> u8 {
        let mut mask = 0;
        if self.x1_action == "hub" {
            mask |= 1;
        }
        if self.x2_action == "hub" {
            mask |= 2;
        }
        mask
    }

    /// 0.10.x `hubButton`（`none` | `x1` | `x2`）→ 0.11 落点 `hub` 的迁移。
    /// 旧路由 hub 压过落点，所以直接覆写对应键的落点即行为等价；迁完把
    /// `hub_button` 置回 `none`，幂等。[`ConfigStore::load_unlocked`] 每次
    /// 加载都跑；迁移结果随下一次 `merge` 保存落盘。
    pub fn migrate_legacy_hub_button(&mut self) {
        match self.hub_button.as_str() {
            "x1" => self.x1_action = "hub".into(),
            "x2" => self.x2_action = "hub".into(),
            _ => {}
        }
        self.hub_button = default_hub_button();
    }
}

/// `hubButton` 的宽容加载：只接受 `none` / `x1` / `x2`，其余（含非字符串）
/// 退回 [`default_hub_button`]。与 [`de_lenient_clipboard_limit`] 同一理由：
/// 手改配置不能拖垮整份配置。invoke 边界走严格版 [`normalize_hub_button`]。
fn de_lenient_hub_button<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(normalize_hub_button(value.as_str().unwrap_or("")).unwrap_or_else(default_hub_button))
}

/// `clipboardLimit` 的宽容加载：数字夹取 5–100，其余（字符串 / 负数 / null /
/// 超出 u64）退回 [`default_clipboard_limit`]。配置文件可被手工编辑，一个
/// 非法数字不能拖垮整份配置（`load()` 对反序列化失败的整体回退是
/// `AppConfig::default()`，会把 API key 等一切设置一起清掉）。
fn de_lenient_clipboard_limit<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(match value {
        serde_json::Value::Number(n) => n
            .as_u64()
            .map(|v| v.clamp(5, 100) as u32)
            .unwrap_or_else(default_clipboard_limit),
        _ => default_clipboard_limit(),
    })
}

fn de_lenient_clipboard_filter_sensitive<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_bool().unwrap_or(true))
}

fn de_lenient_clipboard_custom_keywords<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    let Some(items) = value.as_array() else {
        return Ok(Vec::new());
    };
    let mut terms: Vec<String> = Vec::new();
    let mut seen_lower: std::collections::HashSet<String> = std::collections::HashSet::new();
    for item in items {
        let Some(s) = item.as_str() else {
            continue;
        };
        let cleaned: String = s.chars().filter(|c| !c.is_control()).collect();
        let trimmed = cleaned.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 64 {
            continue;
        }
        if seen_lower.insert(trimmed.to_lowercase()) {
            terms.push(trimmed.to_string());
            if terms.len() >= 100 {
                break;
            }
        }
    }
    Ok(terms)
}

fn de_lenient_clipboard_clear_system_seconds<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(match value {
        serde_json::Value::Number(n) => n
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .and_then(|v| normalize_clipboard_clear_system_seconds(&serde_json::json!(v)))
            .unwrap_or_else(default_clipboard_clear_system_seconds),
        _ => default_clipboard_clear_system_seconds(),
    })
}

fn de_lenient_clipboard_ttl_minutes<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(match value {
        serde_json::Value::Number(n) => n
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .and_then(|v| normalize_clipboard_ttl_minutes(&serde_json::json!(v)))
            .unwrap_or_else(default_clipboard_ttl_minutes),
        _ => default_clipboard_ttl_minutes(),
    })
}

/// `userSnippets` 的宽容加载：形状非法整体退回空表；非法条目（非字符串 /
/// 超 256 字符）**逐条丢弃**、重复与空串清洗、超 100 条截断。与
/// [`de_lenient_clipboard_limit`] 同一理由：手改配置不能拖垮整份配置。
/// invoke 边界仍然走严格版 [`normalize_user_snippets`]（坏输入直接报错）。
fn de_lenient_user_snippets<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    let Some(items) = value.as_array() else {
        return Ok(Vec::new());
    };
    let mut terms: Vec<String> = Vec::new();
    for item in items {
        let Some(s) = item.as_str() else {
            continue;
        };
        let trimmed = s.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 256 {
            continue;
        }
        if !terms.iter().any(|t| t == trimmed) {
            terms.push(trimmed.to_string());
            if terms.len() >= 100 {
                break;
            }
        }
    }
    Ok(terms)
}

/// `panelWidth` 的宽容加载：数字夹取 [`PANEL_WIDTH_MIN`]..=[PANEL_WIDTH_MAX`]，
/// 其余（字符串 / null / 缺失形状）退回默认宽。与
/// [`de_lenient_clipboard_limit`] 同一理由：手改配置不能拖垮整份配置。
/// invoke / merge 边界走 [`normalize_panel_width`]。
fn de_lenient_panel_width<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_f64()
        .map(clamp_panel_width)
        .unwrap_or_else(default_panel_width))
}

/// `userGlossary` 的宽容加载：形状非法整体退空表；非法条目（非字符串 / 超
/// 64 字符）逐条丢弃、重复与空串清洗、超 100 条截断（[`de_lenient_user_snippets`]
/// 同一理由）。invoke 边界严格版在 [`normalize_user_glossary`]。
fn de_lenient_user_glossary<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    let Some(items) = value.as_array() else {
        return Ok(Vec::new());
    };
    let mut terms: Vec<String> = Vec::new();
    for item in items {
        let Some(s) = item.as_str() else {
            continue;
        };
        let trimmed = s.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 64 {
            continue;
        }
        if !terms.iter().any(|t| t == trimmed) {
            terms.push(trimmed.to_string());
            if terms.len() >= 100 {
                break;
            }
        }
    }
    Ok(terms)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ASRConfig {
    #[serde(default = "default_true")]
    pub low_volume_mode: bool,
    /// 麦克风保温：录音结束后不释放麦克风与音频管线，下一次按键立即
    /// 进入最佳收音状态（消除冷启动的头几秒丢字）。默认开启；关闭后
    /// 每次录音重新打开麦克风。
    #[serde(default = "default_true")]
    pub mic_keep_alive: bool,
    #[serde(default)]
    pub microphone_device_id: String,
    #[serde(default)]
    pub microphone_device_label: String,
    /// Cloud ASR endpoint (OpenAI-compatible base URL). Empty means fall back to
    /// the LLM MiMo endpoint / built-in default. `mimoEndpoint` is the
    /// pre-0.5.12 key, kept as a serde alias so existing configs load unchanged.
    #[serde(default, alias = "mimoEndpoint")]
    pub cloud_endpoint: String,
    /// Cloud ASR API key. Empty means fall back to the LLM MiMo API key.
    /// `mimoApiKey` is the pre-0.5.12 key.
    #[serde(default, alias = "mimoApiKey")]
    pub cloud_api_key: String,
    /// Cloud ASR model id (defaults to MiMo's). `mimoModel` is the pre-0.5.12 key.
    #[serde(default = "default_cloud_asr_model", alias = "mimoModel")]
    pub cloud_model: String,
    /// Selected provider preset id (`mimo` | `qwen` | `doubao_ark` | `openai` |
    /// `custom`). A UI hint only — the actual request is driven by `cloud_dialect`.
    #[serde(default = "default_cloud_preset")]
    pub cloud_preset: String,
    /// Request dialect: `chat_asr_data_url` | `chat_openai_audio` | `openai_transcribe`.
    #[serde(default = "default_cloud_dialect")]
    pub cloud_dialect: String,
    /// 自定义热词表（人名/术语正词，功能方案设计 3.2）。双通道：ASR 侧指令
    /// 提示（仅 `chat_openai_audio` 方言）+ 精炼 prompt 热词纠正段。加载走
    /// [`de_lenient_hotwords`]：手改出坏条目逐条丢弃而不是整份配置失败
    /// （[`de_lenient_user_snippets`] 同一理由）。invoke 边界严格校验在
    /// [`normalize_hotwords`]。
    #[serde(default, deserialize_with = "de_lenient_hotwords")]
    pub hotwords: Vec<String>,
    /// 识别语种（`auto` | `zh` | `en`）。官方文档建议明确语种以提升识别
    /// 准确率；`auto` 为自动检测。非法值由 [`crate::asr::normalize_asr_language`] 归一。
    /// 宽容加载见 [`de_lenient_asr_language`]：坏类型不能拖垮整份配置。
    #[serde(default = "default_asr_language", deserialize_with = "de_lenient_asr_language")]
    pub language: String,
}

fn default_cloud_asr_model() -> String {
    "mimo-v2.5-asr".into()
}

fn default_cloud_preset() -> String {
    "mimo".into()
}

fn default_cloud_dialect() -> String {
    "chat_asr_data_url".into()
}

fn default_asr_language() -> String {
    "auto".into()
}

/// `asr.language` 的宽容加载：非字符串 / 未知字面量一律退 `"auto"`
/// （[`de_lenient_refine_style`] 同一理由：手改配置不能拖垮整份配置——
/// `load_unlocked` 的 `unwrap_or_default()` 会把单字段坏类型放大成整份
/// AppConfig 重置）。invoke 边界字符串非法值同样归一 auto。
fn de_lenient_asr_language<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(crate::asr::normalize_asr_language(value.as_str().unwrap_or("")).to_string())
}

fn default_true() -> bool {
    true
}

impl Default for ASRConfig {
    fn default() -> Self {
        Self {
            low_volume_mode: true,
            mic_keep_alive: true,
            microphone_device_id: String::new(),
            microphone_device_label: String::new(),
            cloud_endpoint: String::new(),
            cloud_api_key: String::new(),
            cloud_model: default_cloud_asr_model(),
            cloud_preset: default_cloud_preset(),
            cloud_dialect: default_cloud_dialect(),
            hotwords: Vec::new(),
            language: default_asr_language(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ProviderKeyConfig {
    pub api_key: String,
    pub model: String,
    pub endpoint: String,
}

impl ProviderKeyConfig {
    pub fn with_model(model: &str) -> Self {
        Self {
            model: model.into(),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LLMRefineConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub api_key: String,
    /// 缺键默认 **false**：与 `Default` 实现、渲染层 `constants.ts` 默认值
    /// 三方一致（0.15 审计 MEDIUM——此前 serde 缺键回退 true，老配置缺字段
    /// 会被静默打开「语音输入翻译」）。
    #[serde(default)]
    pub translate_output: bool,
    #[serde(default)]
    pub openai: ProviderKeyConfig,
    #[serde(default)]
    pub deepseek: ProviderKeyConfig,
    #[serde(default)]
    pub openrouter: ProviderKeyConfig,
    #[serde(default)]
    pub tokendance: ProviderKeyConfig,
    #[serde(default)]
    pub mimo: ProviderKeyConfig,
    #[serde(default)]
    pub custom: ProviderKeyConfig,
    /// 用户词表（人名/术语）。非敏感，与 API key 同侧持久化，但不参与脱敏。
    /// 加载走 [`de_lenient_user_glossary`]：手改出坏条目逐条丢弃而不是整份
    /// 配置反序列化失败（[`de_lenient_user_snippets`] 同一理由——`load()` 的
    /// 整体回退会清掉 API key 等一切设置）。invoke 边界严格校验在
    /// [`normalize_user_glossary`]。
    #[serde(default, deserialize_with = "de_lenient_user_glossary")]
    pub user_glossary: Vec<String>,
    /// 口水词清理档位："off" | "rules" | "llm"。非法/缺失值按 "off"。
    #[serde(default)]
    pub filler_cleanup: String,
    /// 风格预设 id（功能方案设计 3.1）：`default` | `email` | `xiaohongshu` |
    /// `weekly` | `brief` | `english-business` | `custom`。风格只改表达方式，
    /// 作用于口述整理工与选区润色改写，翻译/解释不受影响。加载走
    /// [`de_lenient_refine_style`]（非法值退 `default`，不产出风格段）；
    /// invoke 边界走 [`normalize_refine_style`]（非法保留旧值）。
    #[serde(
        default = "default_refine_style",
        deserialize_with = "de_lenient_refine_style"
    )]
    pub refine_style: String,
    /// 选 `custom` 时的自定义风格描述（上限 500 字）。加载/合并均夹取到 500。
    #[serde(default, deserialize_with = "de_lenient_refine_style_custom")]
    pub refine_style_custom: String,
}

impl Default for LLMRefineConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: "mimo".into(),
            endpoint: "https://api.xiaomimimo.com/v1".into(),
            model: "mimo-v2.5".into(),
            api_key: String::new(),
            translate_output: false,
            openai: ProviderKeyConfig::with_model("gpt-4o-mini"),
            deepseek: ProviderKeyConfig::with_model("deepseek-chat"),
            openrouter: ProviderKeyConfig::with_model("openai/gpt-4o-mini"),
            tokendance: ProviderKeyConfig::with_model("deepseek-v4.1-flash"),
            mimo: ProviderKeyConfig {
                model: "mimo-v2.5".into(),
                endpoint: "https://api.xiaomimimo.com/v1".into(),
                ..Default::default()
            },
            custom: ProviderKeyConfig::default(),
            user_glossary: Vec::new(),
            filler_cleanup: "off".into(),
            refine_style: default_refine_style(),
            refine_style_custom: String::new(),
        }
    }
}

fn default_refine_style() -> String {
    "default".into()
}

/// `refineStyle` 的宽容加载：仅接受 7 个字面量，其余（含非字符串）退回
/// [`default_refine_style`]。[`de_lenient_clipboard_limit`] 同一理由：手改
/// 配置不能拖垮整份配置。invoke 边界走 [`normalize_refine_style`]。
fn de_lenient_refine_style<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(normalize_refine_style(value.as_str().unwrap_or("")).unwrap_or_else(default_refine_style))
}

/// `refineStyleCustom` 的宽容加载：非字符串退空（视同未配置自定义风格），
/// 正文夹取到 500 字符（[`de_lenient_clipboard_limit`] 同一理由）。
fn de_lenient_refine_style_custom<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(match value.as_str() {
        Some(s) => s.trim().chars().take(500).collect(),
        None => String::new(),
    })
}

/// `hotwords` 的宽容加载：形状非法整体退空表；非法条目（非字符串 / 超 64
/// 字符）逐条丢弃、重复与空串清洗、超 100 条截断（[`de_lenient_user_snippets`]
/// 同一理由）。invoke 边界严格版在 [`normalize_hotwords`]。
fn de_lenient_hotwords<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    let Some(items) = value.as_array() else {
        return Ok(Vec::new());
    };
    let mut terms: Vec<String> = Vec::new();
    for item in items {
        let Some(s) = item.as_str() else {
            continue;
        };
        let cleaned: String = s.chars().filter(|c| !c.is_control()).collect();
        let trimmed = cleaned.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 64 {
            continue;
        }
        if !terms.iter().any(|t| t == trimmed) {
            terms.push(trimmed.to_string());
            if terms.len() >= 100 {
                break;
            }
        }
    }
    Ok(terms)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HotkeyConfig {
    pub ptt_key: String,
    pub toggle_settings: String,
    pub translate_key: String,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            ptt_key: "Control+Shift+Space".into(),
            toggle_settings: "Control+Shift+,".into(),
            translate_key: "Control+Shift+T".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TranslationConfig {
    pub enabled: bool,
    pub target_language: String,
}

impl Default for TranslationConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            // Select 值口径（`TARGET_LANGUAGES.value`：'english' / 'chinese' …），
            // 与渲染层常量一致；历史手写 "English" 由渲染层 Select 兜底归一。
            target_language: "english".into(),
        }
    }
}

/// 文本注入兼容回退（`inject.mode`，功能方案设计 2.2）。`auto` = paste 失败
/// → type → clipboard 兜底（默认）；`paste` = 剪贴板 + Ctrl/V（现状）；
/// `type` = enigo 逐字键入、不碰剪贴板（游戏 / 远程桌面 / 屏蔽粘贴的输入框）；
/// `clipboard` = 只写剪贴板 + HUD 提示手动粘贴。加载走 [`de_lenient_inject_mode`]：
/// 手改非法值退 `auto` 而不是整份配置失败；invoke 边界走 [`normalize_inject_mode`]。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InjectConfig {
    #[serde(default = "default_inject_mode", deserialize_with = "de_lenient_inject_mode")]
    pub mode: String,
    /// 流式打字机（`inject.streamTyping`）：ASR 增量逐段打进焦点。缺省开；
    /// 仅纯转写 + 非「仅剪贴板」模式生效（`inject::stream_typing_allowed`）。
    /// 宽容加载（[`de_lenient_stream_typing`]）：手改非法值退缺省，不拖垮整段。
    #[serde(
        default = "default_stream_typing",
        deserialize_with = "de_lenient_stream_typing"
    )]
    pub stream_typing: bool,
}

impl Default for InjectConfig {
    fn default() -> Self {
        Self {
            mode: default_inject_mode(),
            stream_typing: default_stream_typing(),
        }
    }
}

fn default_inject_mode() -> String {
    "auto".into()
}

fn default_stream_typing() -> bool {
    true
}

fn de_lenient_inject_mode<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(normalize_inject_mode(value.as_str().unwrap_or("")).unwrap_or_else(default_inject_mode))
}

/// `streamTyping` 宽容反序列化：非布尔值退缺省开——与 `mode` 的逐字段宽容
/// 同一纪律，避免 [`de_lenient_inject`] 的整段 `unwrap_or_default` 把一个
/// 字段的类型错放大成整段重置（连 `mode` 一起丢回 `auto`）。
fn de_lenient_stream_typing<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_bool().unwrap_or_else(default_stream_typing))
}

/// `inject` 段整体宽容：段形状非法（不是对象 / 字段类型错）退默认而不拖垮
/// 整份配置（[`de_lenient_clipboard_limit`] 同一理由：`load()` 的整体回退会
/// 清掉 API key 等一切设置）。
fn de_lenient_inject<'de, D>(deserializer: D) -> Result<InjectConfig, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// 注入模式：仅接受 `auto` / `paste` / `type` / `clipboard`；其余返回 `None`
/// （调用方保留旧值，与 [`normalize_snippet_action`] 同一策略）。
pub fn normalize_inject_mode(raw: &str) -> Option<String> {
    match raw {
        "auto" | "paste" | "type" | "clipboard" => Some(raw.to_string()),
        _ => None,
    }
}

/// 历史记录配置（`history` 段）：统一管理语音识别、翻译、润色、解释说明四类历史的保留时长。
/// `retention_days = 0` 表示永久保留（不自动过期），`1..=3650` 表示保留最近 N 天（默认 90 天）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HistoryConfig {
    #[serde(
        default = "default_history_retention_days",
        deserialize_with = "de_lenient_history_retention_days"
    )]
    pub retention_days: u32,
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            retention_days: default_history_retention_days(),
        }
    }
}

fn default_history_retention_days() -> u32 {
    DEFAULT_HISTORY_RETENTION_DAYS
}

/// `history.retentionDays` 宽容加载：合法整数 `0..=3650` 保留，其余（负数 / 字符串 /
/// 超上限 / null）退回 [`DEFAULT_HISTORY_RETENTION_DAYS`]，不拖垮整份配置。
fn de_lenient_history_retention_days<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(normalize_history_retention_days(&value).unwrap_or_else(default_history_retention_days))
}

/// `history` 段整体宽容：段形状非法时退回默认（90 天），保留其他全部配置。
fn de_lenient_history<'de, D>(deserializer: D) -> Result<HistoryConfig, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// invoke / merge 边界归一 `history.retentionDays`：
/// 接受整数 `0`（永久保留）或 `1..=3650`（天），其余返回 `None`。
pub fn normalize_history_retention_days(raw: &serde_json::Value) -> Option<u32> {
    if let Some(n) = raw.as_u64() {
        if n == 0 {
            return Some(0);
        }
        if (1..=u64::from(MAX_HISTORY_RETENTION_DAYS)).contains(&n) {
            return Some(n as u32);
        }
        return None;
    }
    // Accept exact integral floats (e.g. JSON `30.0`) without accepting fractions or negatives.
    if let Some(f) = raw.as_f64() {
        if f.is_finite()
            && f.fract() == 0.0
            && f >= 0.0
            && f <= f64::from(MAX_HISTORY_RETENTION_DAYS)
        {
            return Some(f as u32);
        }
    }
    None
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    pub app: AppPreferences,
    pub asr: ASRConfig,
    #[serde(rename = "llmRefine")]
    pub llm_refine: LLMRefineConfig,
    pub hotkey: HotkeyConfig,
    pub translation: TranslationConfig,
    #[serde(default)]
    pub mouse: MouseConfig,
    #[serde(default)]
    pub picker: PickerConfig,
    #[serde(default, deserialize_with = "de_lenient_inject")]
    pub inject: InjectConfig,
    #[serde(default, deserialize_with = "de_lenient_history")]
    pub history: HistoryConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            app: AppPreferences::default(),
            asr: ASRConfig::default(),
            llm_refine: LLMRefineConfig::default(),
            hotkey: HotkeyConfig::default(),
            translation: TranslationConfig::default(),
            mouse: MouseConfig::default(),
            picker: PickerConfig::default(),
            inject: InjectConfig::default(),
            history: HistoryConfig::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// Storage root: `%APPDATA%\voice-key` (default) or a portable `<exe_dir>\data\`.
// ---------------------------------------------------------------------------

/// Portable marker file name. Its presence inside `<exe_dir>\data\` (and *only*
/// its presence) flips the data root to the install directory: a bare `data\`
/// directory left behind by a half-finished migration must never be read as
/// portable. The marker is therefore the single source of truth and is written
/// last / removed last — the atomic mode gate.
pub const PORTABLE_MARKER_NAME: &str = ".portable";

/// Which root the current process resolved to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StorageRoot {
    /// `%APPDATA%\voice-key` (or the platform data dir).
    AppData,
    /// `<exe_dir>\data` (portable mode).
    Portable,
}

impl StorageRoot {
    /// The other root — what the settings switch button offers.
    pub fn toggled(self) -> Self {
        match self {
            StorageRoot::AppData => StorageRoot::Portable,
            StorageRoot::Portable => StorageRoot::AppData,
        }
    }
}

/// Directory containing the running executable.
pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
}

/// `<exe_dir>\data`, or `None` when the executable directory is unknown.
pub fn portable_root() -> Option<PathBuf> {
    exe_dir().map(|dir| dir.join("data"))
}

/// The default (non-portable) data root: `%APPDATA%\voice-key`.
pub fn appdata_root() -> PathBuf {
    let base = dirs::config_dir()
        .or_else(dirs::data_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("voice-key")
}

/// Pure portable decision for a given executable directory: portable **iff**
/// the marker file exists. A bare `data\` directory is not enough.
fn storage_root_for(exe_dir: &Path) -> StorageRoot {
    if exe_dir.join("data").join(PORTABLE_MARKER_NAME).is_file() {
        StorageRoot::Portable
    } else {
        StorageRoot::AppData
    }
}

/// Process-wide resolved root. Resolved **once**: the root must not change
/// mid-process — deleting the marker while switching back must not move
/// `history_file()` / `log_dir()` out from under a `ConfigStore` whose path was
/// cached at startup. A switch therefore only takes effect after a restart.
static RESOLVED_ROOT: OnceLock<(StorageRoot, PathBuf)> = OnceLock::new();

fn resolved_root() -> &'static (StorageRoot, PathBuf) {
    RESOLVED_ROOT.get_or_init(|| match exe_dir() {
        Some(dir) => {
            let root = dir.join("data");
            match storage_root_for(&dir) {
                StorageRoot::Portable => (StorageRoot::Portable, root),
                StorageRoot::AppData => (StorageRoot::AppData, appdata_root()),
            }
        }
        None => (StorageRoot::AppData, appdata_root()),
    })
}

/// Which root this process is using (stable for the process lifetime).
pub fn storage_root_kind() -> StorageRoot {
    resolved_root().0
}

/// The active data root. Config / history / stats / logs all derive from it.
pub fn config_dir() -> PathBuf {
    let dir = resolved_root().1.clone();
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn config_file() -> PathBuf {
    config_dir().join("voice-key-config.json")
}

pub fn history_file() -> PathBuf {
    config_dir().join("voice-key-history.json")
}

/// AI 动作历史（翻译 / 润色改写 / 解释说明）独立持久化文件。
pub fn action_history_file() -> PathBuf {
    config_dir().join("voice-key-action-history.json")
}

/// 最近剪贴板环形缓冲（快速插入面板的自建剪贴板历史）。
pub fn clipboard_file() -> PathBuf {
    config_dir().join("voice-key-clipboard.json")
}

/// 最近剪贴板的图片条目正文目录（PNG 正片 + 缩略图，`clipboard.rs` 独占）。
pub fn clipboard_images_dir() -> PathBuf {
    let dir = config_dir().join(CLIPBOARD_IMAGES_DIR_NAME);
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Lifetime stats store, independent from history so history deletion or the
/// retention prune never resets cumulative figures.
pub fn stats_file() -> PathBuf {
    config_dir().join("voice-key-stats.json")
}

pub fn log_dir() -> PathBuf {
    let dir = config_dir().join("logs");
    let _ = fs::create_dir_all(&dir);
    dir
}

// ---------------------------------------------------------------------------
// One-click migration between the two roots.
// ---------------------------------------------------------------------------

/// Data files that must copy byte-for-byte (strict size check after copy).
/// Missing files are skipped (a fresh install may not have created them yet).
const STRICT_DATA_FILES: [&str; 5] = [
    "voice-key-config.json",
    "voice-key-history.json",
    "voice-key-action-history.json",
    "voice-key-stats.json",
    "voice-key-clipboard.json",
];

/// Live log directory, copied with grow-tolerance (the running app may append
/// to the source while it is being copied).
const LOG_DIR_NAME: &str = "logs";

/// Clipboard image payloads (full PNG + thumbnails) referenced by
/// `voice-key-clipboard.json`. Static once written, so copied strictly.
const CLIPBOARD_IMAGES_DIR_NAME: &str = "clipboard-images";

/// Switch the data root to `target`: copy + verify every data file, then flip
/// the marker (the atomic mode gate). Any failure rolls back this round's
/// copies and leaves the current mode untouched — both roots stay intact.
/// Takes effect on the next launch (see [`resolved_root`]).
pub fn switch_storage_root(target: StorageRoot) -> Result<(), String> {
    if target == storage_root_kind() {
        return Ok(());
    }
    let appdata = appdata_root();
    let portable =
        portable_root().ok_or_else(|| "无法解析程序所在目录，无法迁移到安装目录。".to_string())?;
    switch_storage_root_between(target, &appdata, &portable)
}

/// Explicit-roots core of [`switch_storage_root`], injectable so tests never
/// touch the real `%APPDATA%` or the real executable directory.
fn switch_storage_root_between(
    target: StorageRoot,
    appdata: &Path,
    portable: &Path,
) -> Result<(), String> {
    match target {
        StorageRoot::Portable => to_portable(appdata, portable),
        StorageRoot::AppData => to_appdata(appdata, portable),
    }
}

/// `%APPDATA%` → `<exe_dir>\data`: probe, copy, verify, then write the marker.
fn to_portable(appdata: &Path, portable: &Path) -> Result<(), String> {
    probe_writable(portable)
        .map_err(|e| format!("当前安装目录不可写（如 Program Files），请保持默认位置：{e}"))?;
    let mut created = Vec::new();
    if let Err(e) = copy_data_files(appdata, portable, &mut created) {
        rollback(&created);
        return Err(e);
    }
    // The marker is the mode gate: written LAST, only after every file verified.
    if let Err(e) = fs::write(portable.join(PORTABLE_MARKER_NAME), b"") {
        rollback(&created);
        return Err(format!("写入便携标记失败：{e}"));
    }
    Ok(())
}

/// `<exe_dir>\data` → `%APPDATA%`: probe, copy, verify, then remove the marker
/// and clear the portable directory's migration products.
fn to_appdata(appdata: &Path, portable: &Path) -> Result<(), String> {
    probe_writable(appdata).map_err(|e| format!("默认数据目录不可写：{e}"))?;
    let mut created = Vec::new();
    if let Err(e) = copy_data_files(portable, appdata, &mut created) {
        rollback(&created);
        return Err(e);
    }
    // Marker removed LAST: only then does the next launch resolve to AppData.
    if let Err(e) = fs::remove_file(portable.join(PORTABLE_MARKER_NAME)) {
        rollback(&created);
        return Err(format!("移除便携标记失败：{e}"));
    }
    cleanup_portable_root(portable);
    Ok(())
}

/// Probe that `dir` is creatable and writable (write + delete a temp file).
fn probe_writable(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let probe = dir.join(".voice-key-write-probe");
    fs::write(&probe, b"probe").map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&probe);
    Ok(())
}

/// Copy the data files (strict) and the log files (grow-tolerant) from
/// `src_root` to `dst_root`, recording every destination written into `created`
/// so the caller can roll back a partial migration.
fn copy_data_files(
    src_root: &Path,
    dst_root: &Path,
    created: &mut Vec<PathBuf>,
) -> Result<(), String> {
    for name in STRICT_DATA_FILES {
        let src = src_root.join(name);
        if !src.is_file() {
            continue;
        }
        let dst = dst_root.join(name);
        copy_and_verify(&src, &dst, true)?;
        created.push(dst);
    }
    let src_logs = src_root.join(LOG_DIR_NAME);
    if src_logs.is_dir() {
        for entry in fs::read_dir(&src_logs).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
                continue;
            }
            let dst = dst_root.join(LOG_DIR_NAME).join(entry.file_name());
            copy_and_verify(&entry.path(), &dst, false)?;
            created.push(dst);
        }
    }
    let src_images = src_root.join(CLIPBOARD_IMAGES_DIR_NAME);
    if src_images.is_dir() {
        for entry in fs::read_dir(&src_images).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
                continue;
            }
            let dst = dst_root
                .join(CLIPBOARD_IMAGES_DIR_NAME)
                .join(entry.file_name());
            copy_and_verify(&entry.path(), &dst, true)?;
            created.push(dst);
        }
    }
    Ok(())
}

/// Read `src` fully, write it to `dst`, then verify the written size.
fn copy_and_verify(src: &Path, dst: &Path, strict: bool) -> Result<(), String> {
    let data = fs::read(src).map_err(|e| format!("读取 {} 失败：{e}", src.display()))?;
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(dst, &data).map_err(|e| format!("写入 {} 失败：{e}", dst.display()))?;
    verify_copy(data.len() as u64, dst, strict)
}

/// Verify a copy against the source size captured at copy time: `strict` →
/// exact equality (config / history / stats), tolerant → destination at least
/// as large (the live log may grow mid-copy).
fn verify_copy(source_len: u64, dst: &Path, strict: bool) -> Result<(), String> {
    let written = fs::metadata(dst)
        .map_err(|e| format!("校验 {} 失败：{e}", dst.display()))?
        .len();
    let ok = if strict {
        written == source_len
    } else {
        written >= source_len
    };
    if ok {
        Ok(())
    } else {
        Err(format!(
            "校验失败：{} 复制后大小 {} 与源 {} 不符",
            dst.display(),
            written,
            source_len
        ))
    }
}

/// Remove this round's copied files (reverse order). The marker was never
/// written, so the current mode is unchanged and both roots stay intact.
fn rollback(created: &[PathBuf]) {
    for path in created.iter().rev() {
        let _ = fs::remove_file(path);
    }
}

/// Best-effort cleanup of the portable directory after switching back. Strictly
/// limited to our own migration products inside `<exe_dir>\data` — unknown user
/// files are never touched (`remove_dir` only succeeds when it is empty).
fn cleanup_portable_root(portable: &Path) {
    for name in STRICT_DATA_FILES {
        let _ = fs::remove_file(portable.join(name));
    }
    let _ = fs::remove_dir_all(portable.join(LOG_DIR_NAME));
    let _ = fs::remove_dir_all(portable.join(CLIPBOARD_IMAGES_DIR_NAME));
    let _ = fs::remove_file(portable.join(PORTABLE_MARKER_NAME));
    let _ = fs::remove_dir(portable);
}

/// invoke 边界校验用户词表：形状非法/超限报错（渲染层数据不可信），
/// 空串与重复静默清洗。上限 100 条 × 64 字符。
pub fn normalize_user_glossary(raw: Option<&serde_json::Value>) -> Result<Vec<String>, String> {
    let Some(value) = raw else {
        return Ok(Vec::new());
    };
    let items = value
        .as_array()
        .ok_or_else(|| "llmRefine.userGlossary must be an array of strings".to_string())?;
    let mut terms: Vec<String> = Vec::new();
    for item in items {
        let s = item
            .as_str()
            .ok_or_else(|| "llmRefine.userGlossary must contain only strings".to_string())?;
        let trimmed = s.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().count() > 64 {
            return Err("llmRefine.userGlossary entries must be at most 64 characters".into());
        }
        if !terms.iter().any(|t| t == trimmed) {
            terms.push(trimmed.to_string());
        }
    }
    if terms.len() > 100 {
        return Err("llmRefine.userGlossary supports at most 100 entries".into());
    }
    Ok(terms)
}

/// 仅接受三档字面量；其余返回 `None`（调用方保留旧值）。
pub fn normalize_filler_cleanup(raw: &str) -> Option<String> {
    match raw {
        "off" | "rules" | "llm" => Some(raw.to_string()),
        _ => None,
    }
}

/// 风格预设 id：仅接受 7 个字面量；其余返回 `None`（调用方保留旧值，
/// 与 [`normalize_filler_cleanup`] 同一策略）。
pub fn normalize_refine_style(raw: &str) -> Option<String> {
    match raw {
        "default" | "email" | "xiaohongshu" | "weekly" | "brief" | "english-business"
        | "custom" => Some(raw.to_string()),
        _ => None,
    }
}

/// invoke 边界校验热词表（`asr.hotwords`）：形状非法/超限报错，空串与重复
/// 静默清洗，控制字符剥除（防热词拼进提示时注入新指令行）。上限 100 条 ×
/// 64 字符（与 [`normalize_user_glossary`] 同一纪律）。
pub fn normalize_hotwords(raw: Option<&serde_json::Value>) -> Result<Vec<String>, String> {
    let Some(value) = raw else {
        return Ok(Vec::new());
    };
    let items = value
        .as_array()
        .ok_or_else(|| "asr.hotwords must be an array of strings".to_string())?;
    let mut terms: Vec<String> = Vec::new();
    for item in items {
        let s = item
            .as_str()
            .ok_or_else(|| "asr.hotwords must contain only strings".to_string())?;
        let cleaned: String = s.chars().filter(|c| !c.is_control()).collect();
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().count() > 64 {
            return Err("asr.hotwords entries must be at most 64 characters".into());
        }
        if !terms.iter().any(|t| t == trimmed) {
            terms.push(trimmed.to_string());
        }
    }
    if terms.len() > 100 {
        return Err("asr.hotwords supports at most 100 entries".into());
    }
    Ok(terms)
}

/// 侧键落点动作：仅接受 `snippets` / `clipboard` / `both` / `hub`；其余返回
/// `None`（调用方保留旧值，与 [`normalize_filler_cleanup`] 同一策略）。
pub fn normalize_snippet_action(raw: &str) -> Option<String> {
    match raw {
        "snippets" | "clipboard" | "both" | "hub" => Some(raw.to_string()),
        _ => None,
    }
}

/// hub 指定侧键：仅接受 `none` / `x1` / `x2`；其余返回 `None`
/// （调用方保留旧值，与 [`normalize_snippet_action`] 同一策略）。
pub fn normalize_hub_button(raw: &str) -> Option<String> {
    match raw {
        "none" | "x1" | "x2" => Some(raw.to_string()),
        _ => None,
    }
}

/// 剪贴板条数上限：夹取到 5–100（默认 30）。非法类型返回 `None`。
pub fn normalize_clipboard_limit(raw: &serde_json::Value) -> Option<u32> {
    raw.as_u64().map(|n| n.clamp(5, 100) as u32)
}

/// 敏感内容自动清空系统剪贴板秒数：`0`（关闭）或 `5..=300`。其余返回 `None`。
pub fn normalize_clipboard_clear_system_seconds(raw: &serde_json::Value) -> Option<u32> {
    let n = raw.as_u64()?;
    if n == 0 {
        Some(0)
    } else if (5..=300).contains(&n) {
        Some(n as u32)
    } else {
        None
    }
}

/// 普通剪贴板历史自动过期分钟数：`0`（永不过期）或 `1..=10080`（7 天）。
/// 其余返回 `None`。
pub fn normalize_clipboard_ttl_minutes(raw: &serde_json::Value) -> Option<u32> {
    let n = raw.as_u64()?;
    if n == 0 {
        Some(0)
    } else if (1..=10080).contains(&n) {
        Some(n as u32)
    } else {
        None
    }
}

/// invoke 边界校验剪贴板自定义敏感词（`picker.clipboardCustomKeywords`）：
/// 剥除控制字符、trim、按小写去重（匹配时不区分大小写），上限 100 条 × 64 字符。
pub fn normalize_clipboard_custom_keywords(
    raw: Option<&serde_json::Value>,
) -> Result<Vec<String>, String> {
    let Some(value) = raw else {
        return Ok(Vec::new());
    };
    let items = value
        .as_array()
        .ok_or_else(|| "picker.clipboardCustomKeywords must be an array of strings".to_string())?;
    let mut terms: Vec<String> = Vec::new();
    let mut seen_lower: std::collections::HashSet<String> = std::collections::HashSet::new();
    for item in items {
        let s = item
            .as_str()
            .ok_or_else(|| "picker.clipboardCustomKeywords must contain only strings".to_string())?;
        let cleaned: String = s.chars().filter(|c| !c.is_control()).collect();
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().count() > 64 {
            return Err(
                "picker.clipboardCustomKeywords entries must be at most 64 characters".into(),
            );
        }
        if seen_lower.insert(trimmed.to_lowercase()) {
            terms.push(trimmed.to_string());
        }
    }
    if terms.len() > 100 {
        return Err("picker.clipboardCustomKeywords supports at most 100 entries".into());
    }
    Ok(terms)
}

/// `panelWidth` 的 merge 边界归一：数字夹取 240–720，其余（字符串 / null）
/// 忽略（保留旧值）——与 [`normalize_clipboard_limit`] 同一纪律。
pub fn normalize_panel_width(raw: &serde_json::Value) -> Option<f64> {
    raw.as_f64().map(clamp_panel_width)
}

/// invoke 边界校验常用词（`picker.userSnippets`）：形状非法/超限报错，
/// 空串与重复静默清洗。上限 100 条 × 256 字符（0.11 从 64 放宽，剪贴板
/// 固定进常用词要装得下整句；与 [`normalize_user_glossary`] 同一纪律）。
pub fn normalize_user_snippets(raw: Option<&serde_json::Value>) -> Result<Vec<String>, String> {
    let Some(value) = raw else {
        return Ok(Vec::new());
    };
    let items = value
        .as_array()
        .ok_or_else(|| "picker.userSnippets must be an array of strings".to_string())?;
    let mut terms: Vec<String> = Vec::new();
    for item in items {
        let s = item
            .as_str()
            .ok_or_else(|| "picker.userSnippets must contain only strings".to_string())?;
        let trimmed = s.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().count() > 256 {
            return Err("picker.userSnippets entries must be at most 256 characters".into());
        }
        if !terms.iter().any(|t| t == trimmed) {
            terms.push(trimmed.to_string());
        }
    }
    if terms.len() > 100 {
        return Err("picker.userSnippets supports at most 100 entries".into());
    }
    Ok(terms)
}

pub struct ConfigStore {
    path: PathBuf,
}

impl ConfigStore {
    pub fn new() -> Self {
        Self {
            path: config_file(),
        }
    }

    /// Read the config file. Serialized against writers by [`CONFIG_LOCK`] so
    /// a concurrent `fs::write` can never be observed half-written (a torn
    /// read would deserialize to `AppConfig::default()` and could, via
    /// `merge`, wipe stored settings).
    pub fn load(&self) -> AppConfig {
        let _guard = CONFIG_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        self.load_unlocked()
    }

    /// [`Self::load`] without locking. Only call while holding [`CONFIG_LOCK`].
    fn load_unlocked(&self) -> AppConfig {
        let mut config = match fs::read_to_string(&self.path) {
            Ok(raw) => match serde_json::from_str(&raw) {
                Ok(cfg) => cfg,
                Err(e) => {
                    log::warn!("config: store corrupted ({e}); backing up to .bak and using defaults");
                    let _ = fs::write(self.path.with_extension("json.bak"), &raw);
                    AppConfig::default()
                }
            },
            Err(_) => AppConfig::default(),
        };
        // 0.10.x `hubButton` → 0.11 落点 `hub`：每次加载幂等迁移（见
        // [`PickerConfig::migrate_legacy_hub_button`]），落盘随下一次 merge。
        config.picker.migrate_legacy_hub_button();
        config
    }

    /// The config-file write primitive. Not thread-safe on its own: callers
    /// must hold [`CONFIG_LOCK`] (see the module header: every write path
    /// goes through it). Uses temp-file + rename so a crash mid-write cannot
    /// truncate `voice-key-config.json`.
    fn save_unlocked(&self, config: &AppConfig) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| e.to_string())?;
        if let Err(first_err) = fs::rename(&tmp, &self.path) {
            std::thread::sleep(std::time::Duration::from_millis(25));
            if let Err(second_err) = fs::rename(&tmp, &self.path) {
                let _ = fs::remove_file(&tmp);
                return Err(format!("{second_err} (first attempt: {first_err})"));
            }
        }
        Ok(())
    }

    /// Config sent to the renderer never includes plaintext API keys.
    pub fn load_masked(&self) -> AppConfig {
        let mut config = self.load();
        let mask = |value: &str| {
            if value.is_empty() {
                String::new()
            } else {
                STORED_SECRET_PLACEHOLDER.to_string()
            }
        };
        config.asr.cloud_api_key = mask(&config.asr.cloud_api_key);
        config.llm_refine.api_key = mask(&config.llm_refine.api_key);
        config.llm_refine.openai.api_key = mask(&config.llm_refine.openai.api_key);
        config.llm_refine.deepseek.api_key = mask(&config.llm_refine.deepseek.api_key);
        config.llm_refine.openrouter.api_key = mask(&config.llm_refine.openrouter.api_key);
        config.llm_refine.tokendance.api_key = mask(&config.llm_refine.tokendance.api_key);
        config.llm_refine.mimo.api_key = mask(&config.llm_refine.mimo.api_key);
        config.llm_refine.custom.api_key = mask(&config.llm_refine.custom.api_key);
        config
    }

    /// Merge partial config, preserving stored secrets when placeholder is echoed back.
    ///
    /// The whole load -> mutate -> save sequence runs under [`CONFIG_LOCK`]
    /// (same pattern as `stats.rs::STATS_LOCK`): concurrent callers
    /// (`sync_overlay_visibility_flag` on the overlay-rebuild worker thread,
    /// tray / main-thread paths, `set_overlay_position`, `set_config`) can
    /// never interleave and lose each other's updates. Nothing else is locked
    /// inside, so holding it cannot deadlock.
    pub fn merge(&self, partial: &serde_json::Value) -> Result<AppConfig, String> {
        let _guard = CONFIG_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let stored = self.load_unlocked();
        let mut merged = stored.clone();

        if let Some(app) = partial.get("app") {
            // Merge field-by-field (same rationale as `asr` below): patching
            // `language` alone must never reset `overlayVisible`, which is owned
            // by the tray menu and may legitimately differ from the renderer's
            // snapshot. An explicit value always wins; absent keys keep stored.
            if let Some(obj) = app.as_object() {
                if let Some(v) = obj.get("language").and_then(|v| v.as_str()) {
                    // 与 `targetLanguage` 同口径的长度护栏：手改/异常载荷不撑大配置。
                    merged.app.language = v.chars().take(32).collect();
                }
                if let Some(v) = obj.get("autoLaunch").and_then(|v| v.as_bool()) {
                    merged.app.auto_launch = v;
                }
                if let Some(v) = obj.get("overlayVisible").and_then(|v| v.as_bool()) {
                    merged.app.overlay_visible = v;
                }
                // `overlayPosition`: explicit `null` clears the persisted HUD
                // position (capsule falls back to the bottom-center default);
                // a `{ x, y }` object stores it; anything else is ignored so a
                // malformed patch can never corrupt the stored position.
                if let Some(v) = obj.get("overlayPosition") {
                    if v.is_null() {
                        merged.app.overlay_position = None;
                    } else if let Some(pos) = v.as_object().and_then(|o| {
                        let x = o.get("x").and_then(|n| n.as_f64())?;
                        let y = o.get("y").and_then(|n| n.as_f64())?;
                        (x.is_finite() && y.is_finite()).then_some(OverlayPosition { x, y })
                    }) {
                        merged.app.overlay_position = Some(pos);
                    }
                }
                // `overlayDocked`: `null` clears the dock (capsule renders the
                // expanded standby shape); one of the four known work-area
                // edges stores it; anything else is ignored so a malformed
                // patch can never corrupt the stored dock state.
                if let Some(v) = obj.get("overlayDocked") {
                    if v.is_null() {
                        merged.app.overlay_docked = None;
                    } else if let Some(edge) = v.as_str() {
                        if matches!(edge, "left" | "right" | "top" | "bottom") {
                            merged.app.overlay_docked = Some(edge.to_string());
                        }
                    }
                }
            }
        }

        if let Some(asr) = partial.get("asr") {
            // Merge field-by-field: fields absent from the patch keep their
            // stored value. Deserializing the whole struct here would silently
            // reset omitted fields (mimoApiKey / mimoEndpoint / ...) to their
            // serde defaults. An explicit empty string still clears a field.
            if let Some(obj) = asr.as_object() {
                if let Some(v) = obj.get("lowVolumeMode").and_then(|v| v.as_bool()) {
                    merged.asr.low_volume_mode = v;
                }
                if let Some(v) = obj.get("micKeepAlive").and_then(|v| v.as_bool()) {
                    merged.asr.mic_keep_alive = v;
                }
                if let Some(v) = obj.get("microphoneDeviceId").and_then(|v| v.as_str()) {
                    merged.asr.microphone_device_id = v.chars().take(256).collect();
                }
                if let Some(v) = obj.get("microphoneDeviceLabel").and_then(|v| v.as_str()) {
                    merged.asr.microphone_device_label = v.chars().take(128).collect();
                }
                if let Some(v) = obj
                    .get("cloudEndpoint")
                    .or_else(|| obj.get("mimoEndpoint"))
                    .and_then(|v| v.as_str())
                {
                    merged.asr.cloud_endpoint = v.chars().take(512).collect();
                }
                if let Some(v) = obj
                    .get("cloudApiKey")
                    .or_else(|| obj.get("mimoApiKey"))
                    .and_then(|v| v.as_str())
                {
                    if v == STORED_SECRET_PLACEHOLDER {
                        // keep stored value
                    } else {
                        merged.asr.cloud_api_key = v.chars().take(512).collect();
                    }
                }
                if let Some(v) = obj
                    .get("cloudModel")
                    .or_else(|| obj.get("mimoModel"))
                    .and_then(|v| v.as_str())
                {
                    // Store as-is (capped). The MiMo default is applied at request
                    // time for the MiMo preset, so a non-MiMo preset left with an
                    // empty model is not silently rewritten to `mimo-v2.5-asr`.
                    merged.asr.cloud_model = v.chars().take(128).collect();
                }
                if let Some(v) = obj.get("cloudPreset").and_then(|v| v.as_str()) {
                    merged.asr.cloud_preset = v.chars().take(32).collect();
                }
                if let Some(v) = obj.get("cloudDialect").and_then(|v| v.as_str()) {
                    if matches!(
                        v,
                        "chat_asr_data_url" | "chat_openai_audio" | "openai_transcribe"
                    ) {
                        merged.asr.cloud_dialect = v.to_string();
                    }
                }
                if let Some(v) = obj.get("hotwords") {
                    if !v.is_null() {
                        merged.asr.hotwords = normalize_hotwords(Some(v))?;
                    }
                }
                if let Some(v) = obj.get("language") {
                    // 字符串非法值归一 auto；类型不符（null/数字）也归一 auto
                    // 而不是忽略，避免手改坏值残留。
                    if let Some(s) = v.as_str() {
                        merged.asr.language = crate::asr::normalize_asr_language(s).to_string();
                    } else if !v.is_null() {
                        merged.asr.language = "auto".into();
                    }
                }
            }
        }

        if let Some(llm) = partial.get("llmRefine") {
            let mut next = merged.llm_refine.clone();
            if let Some(v) = llm.get("enabled").and_then(|v| v.as_bool()) {
                next.enabled = v;
            }
            if let Some(v) = llm.get("provider").and_then(|v| v.as_str()) {
                next.provider = v.chars().take(64).collect();
            }
            if let Some(v) = llm.get("endpoint").and_then(|v| v.as_str()) {
                next.endpoint = v.chars().take(512).collect();
            }
            if let Some(v) = llm.get("model").and_then(|v| v.as_str()) {
                next.model = v.chars().take(128).collect();
            }
            if let Some(v) = llm.get("translateOutput").and_then(|v| v.as_bool()) {
                next.translate_output = v;
            }
            if let Some(v) = llm.get("apiKey").and_then(|v| v.as_str()) {
                if v == STORED_SECRET_PLACEHOLDER {
                    next.api_key = merged.llm_refine.api_key.clone();
                } else {
                    next.api_key = v.chars().take(512).collect();
                }
            }

            for (key, slot) in [
                ("openai", &mut next.openai),
                ("deepseek", &mut next.deepseek),
                ("openrouter", &mut next.openrouter),
                ("tokendance", &mut next.tokendance),
                ("mimo", &mut next.mimo),
                ("custom", &mut next.custom),
            ] {
                if let Some(provider) = llm.get(key) {
                    if let Some(v) = provider.get("model").and_then(|v| v.as_str()) {
                        slot.model = v.chars().take(128).collect();
                    }
                    if let Some(v) = provider.get("endpoint").and_then(|v| v.as_str()) {
                        slot.endpoint = v.chars().take(512).collect();
                    }
                    if let Some(v) = provider.get("apiKey").and_then(|v| v.as_str()) {
                        if v == STORED_SECRET_PLACEHOLDER {
                            slot.api_key = match key {
                                "openai" => stored.llm_refine.openai.api_key.clone(),
                                "deepseek" => stored.llm_refine.deepseek.api_key.clone(),
                                "openrouter" => stored.llm_refine.openrouter.api_key.clone(),
                                "tokendance" => stored.llm_refine.tokendance.api_key.clone(),
                                "mimo" => stored.llm_refine.mimo.api_key.clone(),
                                _ => stored.llm_refine.custom.api_key.clone(),
                            };
                        } else {
                            slot.api_key = v.chars().take(512).collect();
                        }
                    }
                }
            }

            // Keep top-level model/endpoint in sync for the active custom-compatible provider.
            if next.provider == "custom-compatible" {
                if next.custom.model.trim().is_empty() {
                    next.custom.model = next.model.clone();
                }
                if next.custom.endpoint.trim().is_empty() {
                    next.custom.endpoint = next.endpoint.clone();
                }
                next.model = next.custom.model.clone();
                next.endpoint = next.custom.endpoint.clone();
                next.api_key = next.custom.api_key.clone();
            }

            if let Some(obj) = llm.as_object() {
                if let Some(v) = obj.get("fillerCleanup").and_then(|v| v.as_str()) {
                    if let Some(valid) = normalize_filler_cleanup(v) {
                        next.filler_cleanup = valid;
                    }
                }
                if let Some(v) = obj.get("userGlossary") {
                    if !v.is_null() {
                        next.user_glossary = normalize_user_glossary(Some(v))?;
                    }
                }
                if let Some(v) = obj.get("refineStyle").and_then(|v| v.as_str()) {
                    if let Some(valid) = normalize_refine_style(v) {
                        next.refine_style = valid;
                    }
                }
                if let Some(v) = obj.get("refineStyleCustom").and_then(|v| v.as_str()) {
                    next.refine_style_custom = v.trim().chars().take(500).collect();
                }
            }

            merged.llm_refine = next;
        }

        if let Some(hotkey) = partial.get("hotkey") {
            if let Some(v) = hotkey.get("pttKey").and_then(|v| v.as_str()) {
                merged.hotkey.ptt_key = v.chars().take(128).collect();
            }
            if let Some(v) = hotkey.get("toggleSettings").and_then(|v| v.as_str()) {
                merged.hotkey.toggle_settings = v.chars().take(128).collect();
            }
            if let Some(v) = hotkey.get("translateKey").and_then(|v| v.as_str()) {
                merged.hotkey.translate_key = v.chars().take(128).collect();
            }
        }

        if let Some(translation) = partial.get("translation") {
            if let Some(v) = translation.get("enabled").and_then(|v| v.as_bool()) {
                merged.translation.enabled = v;
            }
            if let Some(v) = translation.get("targetLanguage").and_then(|v| v.as_str()) {
                merged.translation.target_language = v.chars().take(32).collect();
            }
        }

        if let Some(mouse) = partial.get("mouse") {
            if let Some(v) = mouse.get("middleClickPtt").and_then(|v| v.as_bool()) {
                merged.mouse.middle_click_ptt = v;
            }
        }

        if let Some(inject) = partial.get("inject") {
            if let Some(v) = inject.get("mode").and_then(|v| v.as_str()) {
                if let Some(valid) = normalize_inject_mode(v) {
                    merged.inject.mode = valid;
                }
            }
            if let Some(v) = inject.get("streamTyping").and_then(|v| v.as_bool()) {
                merged.inject.stream_typing = v;
            }
        }

        if let Some(picker) = partial.get("picker") {
            // Field-by-field merge (same rationale as `asr`): absent keys keep
            // their stored value so a partial patch never resets the panel.
            if let Some(obj) = picker.as_object() {
                if let Some(v) = obj.get("enabled").and_then(|v| v.as_bool()) {
                    merged.picker.enabled = v;
                }
                if let Some(v) = obj.get("x1Action").and_then(|v| v.as_str()) {
                    if let Some(valid) = normalize_snippet_action(v) {
                        merged.picker.x1_action = valid;
                    }
                }
                if let Some(v) = obj.get("x2Action").and_then(|v| v.as_str()) {
                    if let Some(valid) = normalize_snippet_action(v) {
                        merged.picker.x2_action = valid;
                    }
                }
                // 0.10.x 遗留键：翻译成对应落点 `hub`（旧语义 hub 压过落点），
                // 与 [`PickerConfig::migrate_legacy_hub_button`] 同一迁移。
                if let Some(v) = obj.get("hubButton").and_then(|v| v.as_str()) {
                    match normalize_hub_button(v).as_deref() {
                        Some("x1") => merged.picker.x1_action = "hub".into(),
                        Some("x2") => merged.picker.x2_action = "hub".into(),
                        _ => {}
                    }
                }
                if let Some(v) = obj.get("clipboardEnabled").and_then(|v| v.as_bool()) {
                    merged.picker.clipboard_enabled = v;
                }
                if let Some(v) = obj.get("clipboardLimit") {
                    if let Some(limit) = normalize_clipboard_limit(v) {
                        merged.picker.clipboard_limit = limit;
                    }
                }
                if let Some(v) = obj.get("clipboardFilterSensitive").and_then(|v| v.as_bool()) {
                    merged.picker.clipboard_filter_sensitive = v;
                }
                if let Some(v) = obj.get("clipboardCustomKeywords") {
                    if !v.is_null() {
                        merged.picker.clipboard_custom_keywords =
                            normalize_clipboard_custom_keywords(Some(v))?;
                    }
                }
                if let Some(v) = obj.get("clipboardClearSystemSeconds") {
                    if let Some(seconds) = normalize_clipboard_clear_system_seconds(v) {
                        merged.picker.clipboard_clear_system_seconds = seconds;
                    }
                }
                if let Some(v) = obj.get("clipboardTtlMinutes") {
                    if let Some(minutes) = normalize_clipboard_ttl_minutes(v) {
                        merged.picker.clipboard_ttl_minutes = minutes;
                    }
                }
                if let Some(v) = obj.get("learnSnippets").and_then(|v| v.as_bool()) {
                    merged.picker.learn_snippets = v;
                }
                if let Some(v) = obj.get("userSnippets") {
                    if !v.is_null() {
                        merged.picker.user_snippets = normalize_user_snippets(Some(v))?;
                    }
                }
                // 面板宽度：拖右缘把手的落盘路径（`set_picker_width` 的
                // `persist`）。数字夹取 240–720，非法输入忽略保留旧值。
                if let Some(v) = obj.get("panelWidth") {
                    if let Some(width) = normalize_panel_width(v) {
                        merged.picker.panel_width = width;
                    }
                }
            }
        }

        if let Some(history) = partial.get("history") {
            if let Some(obj) = history.as_object() {
                if let Some(v) = obj.get("retentionDays") {
                    if let Some(days) = normalize_history_retention_days(v) {
                        merged.history.retention_days = days;
                    }
                }
            }
        }

        self.save_unlocked(&merged)?;
        Ok(merged)
    }

    /// 常用词（`picker.userSnippets`）的持锁读-改-写：`update` 拿到当前列表
    /// 就地改（返回 `Err` 中止落盘），成功后整体保存并返回新列表。命令侧
    /// 并发（面板固定 / 删除连点）走这里而不是「load → merge 整表替换」——
    /// 后者两个写者互相覆盖会丢条目。设置页 Textarea 的整表合并仍是另一
    /// 写者（已接受的草稿语义），不在本方法职责内。
    pub fn update_user_snippets<F>(&self, update: F) -> Result<Vec<String>, String>
    where
        F: FnOnce(&mut Vec<String>) -> Result<(), String>,
    {
        let _guard = CONFIG_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let mut stored = self.load_unlocked();
        update(&mut stored.picker.user_snippets)?;
        let list = stored.picker.user_snippets.clone();
        self.save_unlocked(&stored)?;
        Ok(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_user_glossary_trims_dedupes_and_skips_empty() {
        let raw = serde_json::json!([" 张伟 ", "张伟", "", "芷若"]);
        assert_eq!(
            normalize_user_glossary(Some(&raw)).unwrap(),
            vec!["张伟".to_string(), "芷若".to_string()]
        );
        assert_eq!(normalize_user_glossary(None).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn normalize_user_glossary_rejects_malformed_payloads() {
        // 非字符串条目 / 非数组 / 单条超 64 字符 / 超 100 条：invoke 边界拒绝。
        assert!(normalize_user_glossary(Some(&serde_json::json!([42]))).is_err());
        assert!(normalize_user_glossary(Some(&serde_json::json!("张伟"))).is_err());
        assert!(normalize_user_glossary(Some(&serde_json::json!(["x".repeat(65)]))).is_err());
        let many: Vec<String> = (0..120).map(|i| format!("term{i}")).collect();
        assert!(normalize_user_glossary(Some(&serde_json::json!(many))).is_err());
    }

    #[test]
    fn normalize_filler_cleanup_accepts_only_known_modes() {
        assert_eq!(normalize_filler_cleanup("off").as_deref(), Some("off"));
        assert_eq!(normalize_filler_cleanup("rules").as_deref(), Some("rules"));
        assert_eq!(normalize_filler_cleanup("llm").as_deref(), Some("llm"));
        assert_eq!(normalize_filler_cleanup("drop-everything"), None);
    }

    #[test]
    fn normalize_refine_style_accepts_only_known_presets() {
        for id in [
            "default",
            "email",
            "xiaohongshu",
            "weekly",
            "brief",
            "english-business",
            "custom",
        ] {
            assert_eq!(normalize_refine_style(id).as_deref(), Some(id));
        }
        assert_eq!(normalize_refine_style("Email"), None);
        assert_eq!(normalize_refine_style(""), None);
        assert_eq!(normalize_refine_style("drop-everything"), None);
    }

    #[test]
    fn normalize_hotwords_trims_dedupes_and_rejects_malformed() {
        let raw = serde_json::json!([" 芷若 ", "芷若", "", "Zhiruo"]);
        assert_eq!(
            normalize_hotwords(Some(&raw)).unwrap(),
            vec!["芷若".to_string(), "Zhiruo".to_string()]
        );
        assert_eq!(normalize_hotwords(None).unwrap(), Vec::<String>::new());
        assert!(normalize_hotwords(Some(&serde_json::json!([42]))).is_err());
        assert!(normalize_hotwords(Some(&serde_json::json!("芷若"))).is_err());
        assert!(normalize_hotwords(Some(&serde_json::json!(["x".repeat(65)]))).is_err());
        let many: Vec<String> = (0..120).map(|i| format!("h{i}")).collect();
        assert!(normalize_hotwords(Some(&serde_json::json!(many))).is_err());
    }

    #[test]
    fn normalize_snippet_action_accepts_only_known_foci() {
        assert_eq!(normalize_snippet_action("snippets").as_deref(), Some("snippets"));
        assert_eq!(normalize_snippet_action("clipboard").as_deref(), Some("clipboard"));
        assert_eq!(normalize_snippet_action("both").as_deref(), Some("both"));
        assert_eq!(normalize_snippet_action("hub").as_deref(), Some("hub"));
        assert_eq!(normalize_snippet_action("history"), None);
    }

    #[test]
    fn normalize_hub_button_accepts_only_none_x1_x2() {
        assert_eq!(normalize_hub_button("none").as_deref(), Some("none"));
        assert_eq!(normalize_hub_button("x1").as_deref(), Some("x1"));
        assert_eq!(normalize_hub_button("x2").as_deref(), Some("x2"));
        assert_eq!(normalize_hub_button("X1"), None);
        assert_eq!(normalize_hub_button("hub"), None);
    }

    #[test]
    fn hub_button_mask_reads_action_literals() {
        let config = PickerConfig {
            x1_action: "hub".into(),
            ..Default::default()
        };
        assert_eq!(config.hub_button_mask(), 1);
        let config = PickerConfig {
            x2_action: "hub".into(),
            ..Default::default()
        };
        assert_eq!(config.hub_button_mask(), 2);
        let config = PickerConfig {
            x1_action: "hub".into(),
            x2_action: "hub".into(),
            ..Default::default()
        };
        assert_eq!(config.hub_button_mask(), 3);
        assert_eq!(PickerConfig::default().hub_button_mask(), 0);
    }

    /// 0.10.x `hubButton` 迁移：旧语义 hub 压过落点，覆写对应键落点即行为
    /// 等价；迁完 `hub_button` 归 `none`，重复迁移幂等。
    #[test]
    fn migrate_legacy_hub_button_rewrites_action_and_resets_field() {
        let mut config = PickerConfig {
            x1_action: "snippets".into(),
            x2_action: "clipboard".into(),
            hub_button: "x2".into(),
            ..Default::default()
        };
        config.migrate_legacy_hub_button();
        assert_eq!(config.x2_action, "hub");
        assert_eq!(config.x1_action, "snippets");
        assert_eq!(config.hub_button, "none");
        config.migrate_legacy_hub_button();
        assert_eq!(config.x2_action, "hub");

        let mut config = PickerConfig {
            hub_button: "x1".into(),
            ..Default::default()
        };
        config.migrate_legacy_hub_button();
        assert_eq!(config.x1_action, "hub");
        assert_eq!(config.x2_action, "clipboard");

        // none / 非法值不碰落点。
        let mut config = PickerConfig {
            x2_action: "both".into(),
            hub_button: "nope".into(),
            ..Default::default()
        };
        config.migrate_legacy_hub_button();
        assert_eq!(config.x2_action, "both");
    }

    #[test]
    fn normalize_clipboard_limit_clamps_into_range() {
        assert_eq!(
            normalize_clipboard_limit(&serde_json::json!(30)),
            Some(30)
        );
        assert_eq!(normalize_clipboard_limit(&serde_json::json!(1)), Some(5));
        assert_eq!(normalize_clipboard_limit(&serde_json::json!(500)), Some(100));
        assert_eq!(normalize_clipboard_limit(&serde_json::json!(-3)), None);
        assert_eq!(normalize_clipboard_limit(&serde_json::json!("30")), None);
    }

    #[test]
    fn normalize_user_snippets_trims_dedupes_and_rejects_malformed() {
        let raw = serde_json::json!([" 谢谢 ", "谢谢", "", "此致敬礼"]);
        assert_eq!(
            normalize_user_snippets(Some(&raw)).unwrap(),
            vec!["谢谢".to_string(), "此致敬礼".to_string()]
        );
        assert_eq!(normalize_user_snippets(None).unwrap(), Vec::<String>::new());
        assert!(normalize_user_snippets(Some(&serde_json::json!([42]))).is_err());
        assert!(normalize_user_snippets(Some(&serde_json::json!(["x".repeat(257)]))).is_err());
        assert_eq!(
            normalize_user_snippets(Some(&serde_json::json!(["x".repeat(256)]))).unwrap(),
            vec!["x".repeat(256)]
        );
        let many: Vec<String> = (0..120).map(|i| format!("s{i}")).collect();
        assert!(normalize_user_snippets(Some(&serde_json::json!(many))).is_err());
    }

    /// picker 段字段级合并：非法动作/非法上限按既有纪律忽略（保留旧值），
    /// userSnippets 形状非法在 invoke 边界报错。
    #[test]
    fn picker_section_merges_field_by_field() {
        let root = temp_root("picker-merge");
        let store = ConfigStore {
            path: root.join("voice-key-config.json"),
        };

        let merged = store.merge(&serde_json::json!({})).unwrap();
        assert!(merged.picker.enabled);
        assert_eq!(merged.picker.x1_action, "snippets");
        assert_eq!(merged.picker.clipboard_limit, 30);
        assert_eq!(merged.picker.panel_width, 320.0);

        let merged = store
            .merge(&serde_json::json!({
                "picker": {
                    "enabled": false,
                    "x1Action": "both",
                    "hubButton": "x2",
                    "clipboardLimit": 2,
                    "userSnippets": ["好嘞"],
                    "panelWidth": 480.6
                }
            }))
            .unwrap();
        assert!(!merged.picker.enabled);
        assert_eq!(merged.picker.x1_action, "both");
        // 遗留 hubButton 译成落点 hub（旧语义 hub 压过落点），hub_button 归位。
        assert_eq!(merged.picker.x2_action, "hub");
        assert_eq!(merged.picker.hub_button, "none");
        assert_eq!(merged.picker.clipboard_limit, 5); // clamped
        assert_eq!(merged.picker.user_snippets, vec!["好嘞".to_string()]);
        assert_eq!(merged.picker.panel_width, 481.0); // rounded

        // 未提及的字段保留已存值；非法动作 / 非法侧键保留旧值。
        let merged = store
            .merge(&serde_json::json!({ "picker": { "x1Action": "nope", "hubButton": "X9" } }))
            .unwrap();
        assert_eq!(merged.picker.x1_action, "both");
        assert_eq!(merged.picker.x2_action, "hub");
        assert!(!merged.picker.enabled);
        assert_eq!(merged.picker.panel_width, 481.0);

        // 面板宽度越界夹取；非法类型忽略保留旧值。
        let merged = store
            .merge(&serde_json::json!({ "picker": { "panelWidth": 5000 } }))
            .unwrap();
        assert_eq!(merged.picker.panel_width, 720.0);
        let merged = store
            .merge(&serde_json::json!({ "picker": { "panelWidth": "wide" } }))
            .unwrap();
        assert_eq!(merged.picker.panel_width, 720.0);

        assert!(store
            .merge(&serde_json::json!({ "picker": { "userSnippets": [42] } }))
            .is_err());
    }

    #[test]
    fn clamp_panel_width_rounds_and_bounds() {
        assert_eq!(clamp_panel_width(320.0), 320.0);
        assert_eq!(clamp_panel_width(239.9), 240.0);
        assert_eq!(clamp_panel_width(100.0), 240.0);
        assert_eq!(clamp_panel_width(4000.0), 720.0);
        assert_eq!(clamp_panel_width(412.4), 412.0);
        assert_eq!(clamp_panel_width(f64::NAN), 320.0);
        assert_eq!(clamp_panel_width(f64::INFINITY), 320.0);
    }

    #[test]
    fn normalize_inject_mode_accepts_only_known_modes() {
        assert_eq!(normalize_inject_mode("auto").as_deref(), Some("auto"));
        assert_eq!(normalize_inject_mode("paste").as_deref(), Some("paste"));
        assert_eq!(normalize_inject_mode("type").as_deref(), Some("type"));
        assert_eq!(normalize_inject_mode("clipboard").as_deref(), Some("clipboard"));
        assert_eq!(normalize_inject_mode("Auto"), None);
        assert_eq!(normalize_inject_mode("keybd"), None);
    }

    #[test]
    fn history_retention_days_normalize_and_deserialize_leniently() {
        assert_eq!(
            normalize_history_retention_days(&serde_json::json!(0)),
            Some(0)
        );
        assert_eq!(
            normalize_history_retention_days(&serde_json::json!(30)),
            Some(30)
        );
        assert_eq!(
            normalize_history_retention_days(&serde_json::json!(3650)),
            Some(3650)
        );
        assert_eq!(
            normalize_history_retention_days(&serde_json::json!(3651)),
            None
        );
        assert_eq!(normalize_history_retention_days(&serde_json::json!(-1)), None);
        assert_eq!(normalize_history_retention_days(&serde_json::json!("30")), None);
        assert_eq!(normalize_history_retention_days(&serde_json::json!(null)), None);

        // 老配置缺 history 段 → 默认 90 天；坏类型宽容回退 90 天，绝不冲掉整份配置。
        let mut legacy_val = serde_json::to_value(AppConfig::default()).unwrap();
        legacy_val.as_object_mut().unwrap().remove("history");
        let legacy: AppConfig = serde_json::from_value(legacy_val).unwrap();
        assert_eq!(legacy.history.retention_days, 90);

        let mut bad_val = serde_json::to_value(AppConfig::default()).unwrap();
        bad_val["app"]["language"] = serde_json::json!("zh");
        bad_val["history"] = serde_json::json!({ "retentionDays": "forever" });
        let bad: AppConfig = serde_json::from_value(bad_val).unwrap();
        assert_eq!(bad.app.language, "zh");
        assert_eq!(bad.history.retention_days, 90);

        let mut bad_section_val = serde_json::to_value(AppConfig::default()).unwrap();
        bad_section_val["app"]["language"] = serde_json::json!("en");
        bad_section_val["history"] = serde_json::json!("oops");
        let bad_section: AppConfig = serde_json::from_value(bad_section_val).unwrap();
        assert_eq!(bad_section.app.language, "en");
        assert_eq!(bad_section.history.retention_days, 90);
    }

    #[test]
    fn history_section_merges_field_by_field() {
        let root = temp_root("history-merge");
        let path = root.join("voice-key-config.json");
        let store = ConfigStore { path };

        assert_eq!(store.load().history.retention_days, 90);

        let merged = store
            .merge(&serde_json::json!({ "history": { "retentionDays": 30 } }))
            .unwrap();
        assert_eq!(merged.history.retention_days, 30);

        // 0（永久保留）合法写入；非法值忽略保留旧值。
        let merged = store
            .merge(&serde_json::json!({ "history": { "retentionDays": 0 } }))
            .unwrap();
        assert_eq!(merged.history.retention_days, 0);
        let merged = store
            .merge(&serde_json::json!({ "history": { "retentionDays": -5 } }))
            .unwrap();
        assert_eq!(merged.history.retention_days, 0);
        let merged = store
            .merge(&serde_json::json!({ "history": { "retentionDays": 180 } }))
            .unwrap();
        assert_eq!(merged.history.retention_days, 180);

        let _ = fs::remove_dir_all(&root);
    }

    /// `inject` 段宽容加载：段形状非法 / 非法模式都退回默认（`auto`），
    /// 绝不拖垮整份配置（`load()` 对反序列化失败会整体回退默认，一并清空
    /// API key 等设置）。
    #[test]
    fn inject_config_deserializes_leniently() {
        #[derive(serde::Deserialize)]
        struct Wrapper {
            #[serde(default, deserialize_with = "de_lenient_inject")]
            inject: InjectConfig,
        }
        let parse = |raw: &str| -> InjectConfig {
            serde_json::from_str::<Wrapper>(raw).expect("lenient inject must deserialize").inject
        };
        assert_eq!(parse(r#"{"inject":{"mode":"type"}}"#).mode, "type");
        assert_eq!(parse(r#"{"inject":{"mode":"nope"}}"#).mode, "auto");
        assert_eq!(parse(r#"{"inject":{"mode":42}}"#).mode, "auto");
        assert_eq!(parse(r#"{"inject":42}"#).mode, "auto");
        assert_eq!(parse(r#"{}"#).mode, "auto");
        // 旧配置没有 `streamTyping`：按缺省开读，老用户升上来即得打字机。
        assert!(parse(r#"{"inject":{"mode":"type"}}"#).stream_typing);
        assert!(!parse(r#"{"inject":{"streamTyping":false}}"#).stream_typing);
        // 非法布尔值退缺省开，且不牵连 `mode`（逐字段宽容，整段不重置）。
        let parsed = parse(r#"{"inject":{"mode":"type","streamTyping":"yes"}}"#);
        assert_eq!(parsed.mode, "type");
        assert!(parsed.stream_typing);
    }

    #[test]
    fn inject_section_merges_fields() {
        let root = temp_root("inject-merge");
        let store = ConfigStore {
            path: root.join("voice-key-config.json"),
        };
        let merged = store.merge(&serde_json::json!({ "inject": { "mode": "clipboard" } })).unwrap();
        assert_eq!(merged.inject.mode, "clipboard");
        assert!(merged.inject.stream_typing);
        // 非法值保留旧值（与落点 / 侧键同一纪律）。
        let merged = store.merge(&serde_json::json!({ "inject": { "mode": "nope" } })).unwrap();
        assert_eq!(merged.inject.mode, "clipboard");
        let merged = store
            .merge(&serde_json::json!({ "inject": { "streamTyping": false } }))
            .unwrap();
        assert!(!merged.inject.stream_typing);
        // 字段缺省不重置另一半。
        let merged = store.merge(&serde_json::json!({ "inject": { "mode": "type" } })).unwrap();
        assert_eq!(merged.inject.mode, "type");
        assert!(!merged.inject.stream_typing);
    }

    /// `clipboardLimit` 宽容加载：非法数字 / 字符串 / 超界都不能拖垮整份配置
    /// （`load()` 对反序列化失败会整体回退默认，一并清空 API key 等设置）。
    #[test]
    fn clipboard_limit_deserializes_leniently() {
        let parse = |raw: &str| -> PickerConfig {
            serde_json::from_str(raw).expect("lenient picker config must deserialize")
        };
        assert_eq!(parse(r#"{"clipboardLimit":50}"#).clipboard_limit, 50);
        assert_eq!(parse(r#"{"clipboardLimit":-3}"#).clipboard_limit, 30);
        assert_eq!(parse(r#"{"clipboardLimit":"abc"}"#).clipboard_limit, 30);
        assert_eq!(parse(r#"{"clipboardLimit":999}"#).clipboard_limit, 100);
        assert_eq!(parse(r#"{}"#).clipboard_limit, 30);
    }

    /// `hubButton` 宽容加载：非法值（含非字符串）退回 `none`，绝不拖垮整份
    /// 配置（同 `clipboardLimit` 理由）。
    #[test]
    fn hub_button_deserializes_leniently() {
        let parse = |raw: &str| -> PickerConfig {
            serde_json::from_str(raw).expect("lenient picker config must deserialize")
        };
        assert_eq!(parse(r#"{"hubButton":"x2"}"#).hub_button, "x2");
        assert_eq!(parse(r#"{"hubButton":"X1"}"#).hub_button, "none");
        assert_eq!(parse(r#"{"hubButton":1}"#).hub_button, "none");
        assert_eq!(parse(r#"{"hubButton":null}"#).hub_button, "none");
        assert_eq!(parse(r#"{}"#).hub_button, "none");
    }

    /// `userSnippets` 宽容加载：形状非法整体退回空表、坏条目丢弃、超限截断
    /// ——手改配置不能拖垮整份配置（同 `clipboardLimit` 理由）。
    #[test]
    fn user_snippets_deserializes_leniently() {
        let parse = |raw: &str| -> PickerConfig {
            serde_json::from_str(raw).expect("lenient picker config must deserialize")
        };
        assert_eq!(
            parse(r#"{"userSnippets":[" 好嘞 ","好嘞","",42,"此致敬礼"]}"#).user_snippets,
            vec!["好嘞".to_string(), "此致敬礼".to_string()]
        );
        // 形状非法（非数组）→ 空表，而不是整份配置解析失败。
        assert_eq!(parse(r#"{"userSnippets":42}"#).user_snippets, Vec::<String>::new());
        assert_eq!(parse(r#"{"userSnippets":"好嘞"}"#).user_snippets, Vec::<String>::new());
        // 超 256 字符的条目逐条丢弃（不拖垮整份）。
        let over: String = "x".repeat(257);
        assert_eq!(
            parse(&format!(r#"{{"userSnippets":["{over}","好嘞"]}}"#)).user_snippets,
            vec!["好嘞".to_string()]
        );
        // 超 100 条截断到 100。
        let many = (0..120).map(|i| format!("\"s{i}\"")).collect::<Vec<_>>().join(",");
        assert_eq!(parse(&format!(r#"{{"userSnippets":[{many}]}}"#)).user_snippets.len(), 100);
    }

    /// `userGlossary` 宽容加载：手改出坏条目逐条丢弃而不是整份配置反序列化
    /// 失败（0.15 审计 MEDIUM——此前缺 `de_lenient` 兄弟，一个坏条目会触发
    /// `load()` 整体回退、清空 API key）。
    #[test]
    fn user_glossary_deserializes_leniently() {
        let parse = |raw: &str| -> LLMRefineConfig {
            serde_json::from_str(raw).expect("lenient refine config must deserialize")
        };
        assert_eq!(
            parse(r#"{"userGlossary":[" 张伟 ","张伟","",42,"芷若"]}"#).user_glossary,
            vec!["张伟".to_string(), "芷若".to_string()]
        );
        // 形状非法（非数组）→ 空表，而不是整份配置解析失败。
        assert_eq!(
            parse(r#"{"userGlossary":42}"#).user_glossary,
            Vec::<String>::new()
        );
        // 超 64 字符的条目逐条丢弃（不拖垮整份）。
        let over: String = "x".repeat(65);
        assert_eq!(
            parse(&format!(r#"{{"userGlossary":["{over}","芷若"]}}"#)).user_glossary,
            vec!["芷若".to_string()]
        );
    }

    /// `translateOutput` 缺键默认 false：与 `Default` 实现、渲染层
    /// `constants.ts` 默认三方一致（0.15 审计——此前 serde 缺键回退 true）。
    #[test]
    fn translate_output_defaults_to_false_when_missing() {
        let cfg: LLMRefineConfig = serde_json::from_str("{}").expect("parse");
        assert!(!cfg.translate_output);
    }

    /// `refineStyle` / `refineStyleCustom` 宽容加载：非法 id 退 `default`、
    /// 自定义描述夹取 500 字、非字符串退空——手改配置不能拖垮整份配置
    /// （同 `clipboardLimit` 理由）。
    #[test]
    fn refine_style_fields_deserialize_leniently() {
        let parse = |raw: &str| -> LLMRefineConfig {
            serde_json::from_str(raw).expect("lenient llmRefine config must deserialize")
        };
        assert_eq!(parse(r#"{"refineStyle":"weekly"}"#).refine_style, "weekly");
        assert_eq!(parse(r#"{"refineStyle":"bogus"}"#).refine_style, "default");
        assert_eq!(parse(r#"{"refineStyle":42}"#).refine_style, "default");
        assert_eq!(parse(r#"{}"#).refine_style, "default");
        let over: String = "长".repeat(600);
        let parsed = parse(&format!(r#"{{"refineStyleCustom":"{over}"}}"#));
        assert_eq!(parsed.refine_style_custom.chars().count(), 500);
        assert_eq!(parse(r#"{"refineStyleCustom":42}"#).refine_style_custom, "");
    }

    /// `hotwords` 宽容加载：坏条目逐条丢弃、超限截断（同 `userSnippets` 理由）。
    #[test]
    fn hotwords_deserialize_leniently() {
        let parse = |raw: &str| -> ASRConfig {
            serde_json::from_str(raw).expect("lenient asr config must deserialize")
        };
        assert_eq!(
            parse(r#"{"hotwords":[" 芷若 ","芷若","",42]}"#).hotwords,
            vec!["芷若".to_string()]
        );
        assert_eq!(parse(r#"{"hotwords":42}"#).hotwords, Vec::<String>::new());
        let over: String = "x".repeat(65);
        assert_eq!(
            parse(&format!(r#"{{"hotwords":["{over}","好嘞"]}}"#)).hotwords,
            vec!["好嘞".to_string()]
        );
        let many = (0..120)
            .map(|i| format!("\"h{i}\""))
            .collect::<Vec<_>>()
            .join(",");
        assert_eq!(
            parse(&format!(r#"{{"hotwords":[{many}]}}"#)).hotwords.len(),
            100
        );
    }

    /// 风格与热词的合并语义：非法 id 保留旧值，自定义描述夹取 500 字，
    /// 热词整表替换（与 userGlossary 同一语义），未提及的字段不动。
    #[test]
    fn refine_style_and_hotwords_merge() {
        let root = temp_root("style-hotwords-merge");
        let store = ConfigStore {
            path: root.join("voice-key-config.json"),
        };
        let merged = store
            .merge(&serde_json::json!({
                "llmRefine": { "refineStyle": "email", "refineStyleCustom": "  邮件口吻  " },
                "asr": { "hotwords": ["芷若", "Zhiruo"] }
            }))
            .unwrap();
        assert_eq!(merged.llm_refine.refine_style, "email");
        assert_eq!(merged.llm_refine.refine_style_custom, "邮件口吻");
        assert_eq!(
            merged.asr.hotwords,
            vec!["芷若".to_string(), "Zhiruo".to_string()]
        );

        // 非法 id 保留旧值；未提及的字段保留已存值。
        let merged = store
            .merge(&serde_json::json!({ "llmRefine": { "refineStyle": "bogus" } }))
            .unwrap();
        assert_eq!(merged.llm_refine.refine_style, "email");
        assert_eq!(merged.llm_refine.refine_style_custom, "邮件口吻");
        assert_eq!(
            merged.asr.hotwords,
            vec!["芷若".to_string(), "Zhiruo".to_string()]
        );
    }

    /// 识别语种合并：只认 `auto`/`zh`/`en`（含 locale 后缀），非法值归一为
    /// `auto` 而不是整份拒绝；未提及该字段时保留已存值。
    #[test]
    fn asr_language_merges_and_normalizes() {
        let root = temp_root("asr-language-merge");
        let store = ConfigStore {
            path: root.join("voice-key-config.json"),
        };

        let merged = store.merge(&serde_json::json!({})).unwrap();
        assert_eq!(merged.asr.language, "auto");

        let merged = store
            .merge(&serde_json::json!({ "asr": { "language": "zh-CN" } }))
            .unwrap();
        assert_eq!(merged.asr.language, "zh");

        // 未提及的字段保留已存值。
        let merged = store
            .merge(&serde_json::json!({ "asr": { "hotwords": ["文晓"] } }))
            .unwrap();
        assert_eq!(merged.asr.language, "zh");

        let merged = store
            .merge(&serde_json::json!({ "asr": { "language": "klingon" } }))
            .unwrap();
        assert_eq!(merged.asr.language, "auto");
    }

    /// `asr.language` 宽容加载：坏类型（null/数字）退 auto，不能让
    /// `load_unlocked` 的 `unwrap_or_default()` 把整份配置重置。
    #[test]
    fn asr_language_deserializes_leniently() {
        #[derive(serde::Deserialize)]
        struct Wrapper {
            #[serde(default)]
            asr: ASRConfig,
        }
        let parse = |raw: &str| -> String {
            serde_json::from_str::<Wrapper>(raw)
                .expect("lenient asr.language must deserialize")
                .asr
                .language
        };
        assert_eq!(parse(r#"{"asr":{"language":"zh"}}"#), "zh");
        assert_eq!(parse(r#"{"asr":{"language":42}}"#), "auto");
        assert_eq!(parse(r#"{"asr":{"language":null}}"#), "auto");
        assert_eq!(parse(r#"{"asr":{}}"#), "auto");
    }

    /// 麦克风保温开关：默认开启，micKeepAlive 补丁可关可开，未提及该字段的
    /// 补丁绝不改写已存值（与 lowVolumeMode 同款字段级合并语义）。
    #[test]
    fn asr_mic_keep_alive_merges_and_defaults_to_on() {
        let root = temp_root("keep-alive");
        let store = ConfigStore {
            path: root.join("voice-key-config.json"),
        };

        // 老配置没有该字段 → 反序列化默认 true。
        let merged = store.merge(&serde_json::json!({})).unwrap();
        assert!(merged.asr.mic_keep_alive);

        let merged = store
            .merge(&serde_json::json!({ "asr": { "micKeepAlive": false } }))
            .unwrap();
        assert!(!merged.asr.mic_keep_alive);

        // 未提及的补丁保留已存值。
        let merged = store
            .merge(&serde_json::json!({ "asr": { "lowVolumeMode": true } }))
            .unwrap();
        assert!(!merged.asr.mic_keep_alive);

        let merged = store
            .merge(&serde_json::json!({ "asr": { "micKeepAlive": true } }))
            .unwrap();
        assert!(merged.asr.mic_keep_alive);

        let _ = fs::remove_dir_all(&root);
    }

    // ---- storage root / one-click migration --------------------------------
    //
    // Every test works inside its own `std::env::temp_dir()` sandbox: the real
    // `%APPDATA%\voice-key` and the real executable directory are NEVER touched.

    /// Unique, isolated temp directory for one test.
    fn temp_root(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("voice-key-test-{tag}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Seed a root with every strict data file and one live log file.
    fn seed_root(root: &Path) {
        for name in STRICT_DATA_FILES {
            fs::write(root.join(name), format!("{{\"seed\":\"{name}\"}}").as_bytes()).unwrap();
        }
        fs::create_dir_all(root.join(LOG_DIR_NAME)).unwrap();
        fs::write(root.join(LOG_DIR_NAME).join("voice-key.log"), b"log line\n").unwrap();
    }

    #[test]
    fn portable_decision_requires_the_marker_file() {
        let exe = temp_root("exe-none");
        assert_eq!(storage_root_for(&exe), StorageRoot::AppData);

        // A bare `data\` directory (a half-finished migration) is NOT portable.
        fs::create_dir_all(exe.join("data")).unwrap();
        assert_eq!(storage_root_for(&exe), StorageRoot::AppData);

        // Only the marker flips the root.
        fs::write(exe.join("data").join(PORTABLE_MARKER_NAME), b"").unwrap();
        assert_eq!(storage_root_for(&exe), StorageRoot::Portable);

        let _ = fs::remove_dir_all(&exe);
    }

    #[test]
    fn migrate_to_portable_copies_files_and_writes_the_marker() {
        let appdata = temp_root("appdata-to-portable");
        let portable = temp_root("portable-target");
        seed_root(&appdata);

        switch_storage_root_between(StorageRoot::Portable, &appdata, &portable).unwrap();

        assert!(portable.join(PORTABLE_MARKER_NAME).is_file());
        for name in STRICT_DATA_FILES {
            assert_eq!(
                fs::read(portable.join(name)).unwrap(),
                fs::read(appdata.join(name)).unwrap(),
                "{name} must copy byte-for-byte"
            );
        }
        assert_eq!(
            fs::read(portable.join(LOG_DIR_NAME).join("voice-key.log")).unwrap(),
            b"log line\n"
        );
        // The source root is left untouched.
        assert!(appdata.join("voice-key-config.json").is_file());

        let _ = fs::remove_dir_all(&appdata);
        let _ = fs::remove_dir_all(&portable);
    }

    #[test]
    fn migrate_back_to_appdata_removes_the_marker_and_cleans_the_portable_dir() {
        let appdata = temp_root("appdata-target");
        let portable = temp_root("portable-source");
        seed_root(&portable);
        fs::write(portable.join(PORTABLE_MARKER_NAME), b"").unwrap();
        // An unknown user file the cleanup must never delete.
        fs::write(portable.join("user-note.txt"), b"keep me").unwrap();

        switch_storage_root_between(StorageRoot::AppData, &appdata, &portable).unwrap();

        assert!(!portable.join(PORTABLE_MARKER_NAME).exists());
        for name in STRICT_DATA_FILES {
            assert!(appdata.join(name).is_file(), "{name} must land in AppData");
            assert!(!portable.join(name).exists(), "{name} must be cleaned up");
        }
        // The unknown user file (and therefore the non-empty directory) survives.
        assert!(portable.join("user-note.txt").is_file());
        assert!(portable.is_dir());

        let _ = fs::remove_dir_all(&appdata);
        let _ = fs::remove_dir_all(&portable);
    }

    #[test]
    fn failed_migration_rolls_back_and_leaves_both_roots_intact() {
        let appdata = temp_root("appdata-rollback");
        let portable = temp_root("portable-rollback");
        seed_root(&appdata);
        // Make the *second* strict file's destination a directory, so the copy
        // fails after the first file already landed in the target.
        fs::create_dir_all(portable.join("voice-key-history.json")).unwrap();

        let result = switch_storage_root_between(StorageRoot::Portable, &appdata, &portable);
        assert!(
            result.is_err(),
            "a mid-copy failure must surface as an error"
        );

        // No marker (the mode gate was never written) …
        assert!(!portable.join(PORTABLE_MARKER_NAME).exists());
        // … and this round's already-copied file was rolled back.
        assert!(!portable.join("voice-key-config.json").exists());
        // The source root is fully intact.
        assert!(appdata.join("voice-key-config.json").is_file());
        assert!(appdata.join("voice-key-history.json").is_file());

        let _ = fs::remove_dir_all(&appdata);
        let _ = fs::remove_dir_all(&portable);
    }

    #[test]
    fn migration_skips_absent_files() {
        let appdata = temp_root("appdata-partial");
        let portable = temp_root("portable-partial");
        fs::write(appdata.join("voice-key-config.json"), b"{}").unwrap();

        switch_storage_root_between(StorageRoot::Portable, &appdata, &portable).unwrap();

        assert!(portable.join(PORTABLE_MARKER_NAME).is_file());
        assert!(portable.join("voice-key-config.json").is_file());
        assert!(!portable.join("voice-key-history.json").exists());

        let _ = fs::remove_dir_all(&appdata);
        let _ = fs::remove_dir_all(&portable);
    }

    #[test]
    fn verify_copy_rejects_a_size_mismatch() {
        let dir = temp_root("verify");
        let dst = dir.join("dst.bin");
        fs::write(&dst, b"12345").unwrap();

        // Strict (config / history / stats): exact size required.
        assert!(verify_copy(5, &dst, true).is_ok());
        assert!(verify_copy(4, &dst, true).is_err());
        assert!(verify_copy(6, &dst, true).is_err());

        // Tolerant (live log): destination must be at least as large.
        assert!(verify_copy(4, &dst, false).is_ok());
        assert!(verify_copy(5, &dst, false).is_ok());
        assert!(verify_copy(6, &dst, false).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn probe_writable_rejects_a_path_under_a_regular_file() {
        let dir = temp_root("probe");
        let file = dir.join("a-file");
        fs::write(&file, b"x").unwrap();
        // `create_dir_all(<file>/child)` cannot succeed — mirrors the Program
        // Files rejection the UI turns into a friendly message.
        assert!(probe_writable(&file.join("child")).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn storage_root_toggles_between_the_two_kinds() {
        assert_eq!(StorageRoot::AppData.toggled(), StorageRoot::Portable);
        assert_eq!(StorageRoot::Portable.toggled(), StorageRoot::AppData);
    }

    #[test]
    fn clipboard_privacy_fields_normalize_and_deserialize_leniently() {
        let parse = |raw: &str| -> PickerConfig {
            serde_json::from_str(raw).expect("lenient picker config must deserialize")
        };
        // 缺省值：过滤开、无自定义词、30 秒清空系统剪贴板、TTL 0（永不过期）。
        let def = parse("{}");
        assert!(def.clipboard_filter_sensitive);
        assert!(def.clipboard_custom_keywords.is_empty());
        assert_eq!(def.clipboard_clear_system_seconds, 30);
        assert_eq!(def.clipboard_ttl_minutes, 0);

        // 合法值正确读入。
        let ok = parse(
            r#"{
                "clipboardFilterSensitive": false,
                "clipboardCustomKeywords": [" 密码 ", "TOKEN", "token", "", 42],
                "clipboardClearSystemSeconds": 15,
                "clipboardTtlMinutes": 60
            }"#,
        );
        assert!(!ok.clipboard_filter_sensitive);
        assert_eq!(
            ok.clipboard_custom_keywords,
            vec!["密码".to_string(), "TOKEN".to_string()]
        );
        assert_eq!(ok.clipboard_clear_system_seconds, 15);
        assert_eq!(ok.clipboard_ttl_minutes, 60);

        // 关闭态 0 合法，非法值与坏类型退回默认。
        let off = parse(r#"{"clipboardClearSystemSeconds":0,"clipboardTtlMinutes":0}"#);
        assert_eq!(off.clipboard_clear_system_seconds, 0);
        assert_eq!(off.clipboard_ttl_minutes, 0);

        let bad = parse(
            r#"{
                "clipboardFilterSensitive": "no",
                "clipboardCustomKeywords": 123,
                "clipboardClearSystemSeconds": 3,
                "clipboardTtlMinutes": 99999
            }"#,
        );
        assert!(bad.clipboard_filter_sensitive);
        assert!(bad.clipboard_custom_keywords.is_empty());
        assert_eq!(bad.clipboard_clear_system_seconds, 30);
        assert_eq!(bad.clipboard_ttl_minutes, 0);

        // normalize 边界。
        assert_eq!(
            normalize_clipboard_clear_system_seconds(&serde_json::json!(0)),
            Some(0)
        );
        assert_eq!(
            normalize_clipboard_clear_system_seconds(&serde_json::json!(5)),
            Some(5)
        );
        assert_eq!(
            normalize_clipboard_clear_system_seconds(&serde_json::json!(300)),
            Some(300)
        );
        assert_eq!(
            normalize_clipboard_clear_system_seconds(&serde_json::json!(4)),
            None
        );
        assert_eq!(
            normalize_clipboard_clear_system_seconds(&serde_json::json!(301)),
            None
        );
        assert_eq!(
            normalize_clipboard_ttl_minutes(&serde_json::json!(0)),
            Some(0)
        );
        assert_eq!(
            normalize_clipboard_ttl_minutes(&serde_json::json!(1)),
            Some(1)
        );
        assert_eq!(
            normalize_clipboard_ttl_minutes(&serde_json::json!(10080)),
            Some(10080)
        );
        assert_eq!(
            normalize_clipboard_ttl_minutes(&serde_json::json!(10081)),
            None
        );
    }

    #[test]
    fn clipboard_privacy_fields_merge_field_by_field() {
        let root = temp_root("clipboard-privacy-merge");
        let store = ConfigStore {
            path: root.join("voice-key-config.json"),
        };

        let merged = store
            .merge(&serde_json::json!({
                "picker": {
                    "clipboardFilterSensitive": false,
                    "clipboardCustomKeywords": ["secret", " 内部密钥 ", "secret"],
                    "clipboardClearSystemSeconds": 60,
                    "clipboardTtlMinutes": 30
                }
            }))
            .unwrap();
        assert!(!merged.picker.clipboard_filter_sensitive);
        assert_eq!(
            merged.picker.clipboard_custom_keywords,
            vec!["secret".to_string(), "内部密钥".to_string()]
        );
        assert_eq!(merged.picker.clipboard_clear_system_seconds, 60);
        assert_eq!(merged.picker.clipboard_ttl_minutes, 30);

        // 非法值保留旧值，不重置其他字段。
        let merged = store
            .merge(&serde_json::json!({
                "picker": {
                    "clipboardClearSystemSeconds": 2,
                    "clipboardTtlMinutes": -5
                }
            }))
            .unwrap();
        assert!(!merged.picker.clipboard_filter_sensitive);
        assert_eq!(merged.picker.clipboard_clear_system_seconds, 60);
        assert_eq!(merged.picker.clipboard_ttl_minutes, 30);

        // 清空自定义词数组与归零开关。
        let merged = store
            .merge(&serde_json::json!({
                "picker": {
                    "clipboardCustomKeywords": [],
                    "clipboardClearSystemSeconds": 0,
                    "clipboardTtlMinutes": 0
                }
            }))
            .unwrap();
        assert!(merged.picker.clipboard_custom_keywords.is_empty());
        assert_eq!(merged.picker.clipboard_clear_system_seconds, 0);
        assert_eq!(merged.picker.clipboard_ttl_minutes, 0);

        assert!(store
            .merge(&serde_json::json!({ "picker": { "clipboardCustomKeywords": [42] } }))
            .is_err());

        let _ = fs::remove_dir_all(&root);
    }
}
