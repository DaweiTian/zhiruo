use crate::config::{action_history_file, history_file, ConfigStore};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryItem {
    pub id: String,
    pub timestamp: u64,
    pub text: String,
    /// Audio duration in milliseconds. Field name must stay `duration` so
    /// `rename_all = "camelCase"` serializes it as `duration` (the frontend
    /// reads `item.duration` in ms). Legacy records lack the key and
    /// deserialize to `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<u64>,
    /// 来源标记：`None` = 语音听写（语音识别历史默认形态）；旧版曾写入 `Some("selection")`
    /// 作为选区动作替换前原文快照，现由独立 `ActionHistoryManager` 记录完整原文与结果，
    /// 语音识别历史读取时过滤掉旧 `source == Some("selection")` 条目以保持纯净。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct HistoryStore {
    items: Vec<HistoryItem>,
}

/// AI 动作历史类别（翻译 / 润色改写 / 解释说明）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActionHistoryKind {
    Translate,
    Polish,
    Explain,
}

impl ActionHistoryKind {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "translate" => Ok(Self::Translate),
            "polish" => Ok(Self::Polish),
            "explain" => Ok(Self::Explain),
            other => Err(format!("未知的历史记录类别: {other}")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Translate => "translate",
            Self::Polish => "polish",
            Self::Explain => "explain",
        }
    }
}

/// AI 动作触发来源：快捷 Hub / 选区快捷键 / 语音听写链路。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActionSource {
    Hub,
    Hotkey,
    Dictation,
}

/// 单次 AI 动作消耗的 Token 统计（写入历史条目，兼容旧记录缺省为 None）。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionTokenUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    #[serde(default)]
    pub estimated: bool,
}

impl From<crate::llm::LlmUsage> for ActionTokenUsage {
    fn from(u: crate::llm::LlmUsage) -> Self {
        Self {
            prompt_tokens: u.prompt_tokens,
            completion_tokens: u.completion_tokens,
            total_tokens: u.total_tokens,
            estimated: u.estimated,
        }
    }
}

/// 翻译 / 润色改写 / 解释说明历史记录条目。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionHistoryItem {
    pub id: String,
    pub kind: ActionHistoryKind,
    pub timestamp: u64,
    /// 输入原文（选区文本）。
    pub original: String,
    /// 输出结果（译文 / 润色结果 / 解释说明）。
    pub result: String,
    /// 仅翻译历史携带目标语言（如 `english` / `chinese` / `japanese` 等）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_language: Option<String>,
    /// 触发来源（`hub` / `hotkey` / `dictation`）；旧记录缺键为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ActionSource>,
    /// 本次 LLM 调用 Token 消耗；旧记录缺键为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<ActionTokenUsage>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ActionHistoryStore {
    items: Vec<ActionHistoryItem>,
}

/// 语音识别历史最大条数上限（在「永久保留」模式下防止单文件无限膨胀）。
const MAX_VOICE_HISTORY_ITEMS: usize = 10_000;
/// 单条语音历史最大字符数（防异常载荷撑大磁盘 JSON）。
const MAX_VOICE_FIELD_CHARS: usize = 64 * 1024;
/// 单类 AI 动作历史的最大条数上限（在「永久保留」模式下防止单文件无限膨胀）。
const MAX_ACTION_ITEMS_PER_KIND: usize = 2000;
/// 单条动作历史的单字段最大字符数（防极端负载撑大磁盘 JSON）。
const MAX_ACTION_FIELD_CHARS: usize = 64 * 1024;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn current_retention_days() -> u32 {
    ConfigStore::new().load().history.retention_days
}

/// 纯函数：根据当前时间戳与保留天数计算过期截止点（毫秒）。
/// `retention_days == 0` 表示永久保留，返回 `None`。
pub(crate) fn retention_cutoff_ms(now: u64, retention_days: u32) -> Option<u64> {
    if retention_days == 0 {
        return None;
    }
    let window_ms = u64::from(retention_days).saturating_mul(24 * 60 * 60 * 1000);
    Some(now.saturating_sub(window_ms))
}

/// 纯函数：按保留天数裁剪列表，返回是否发生了删减。
fn prune_vec_by_retention<T, F>(items: &mut Vec<T>, now: u64, retention_days: u32, ts_of: F) -> bool
where
    F: Fn(&T) -> u64,
{
    let Some(cutoff) = retention_cutoff_ms(now, retention_days) else {
        return false;
    };
    let before = items.len();
    items.retain(|item| ts_of(item) >= cutoff);
    items.len() < before
}

fn new_item_id(now: u64) -> String {
    format!("{}-{}", now, uuid::Uuid::new_v4().simple())
}

fn load_voice_from(path: &Path) -> HistoryStore {
    match fs::read_to_string(path) {
        Ok(raw) => match serde_json::from_str(&raw) {
            Ok(store) => store,
            Err(e) => {
                log::warn!("history: store corrupted ({e}); keeping .bak and starting empty");
                let _ = fs::write(path.with_extension("json.bak"), &raw);
                HistoryStore::default()
            }
        },
        Err(_) => HistoryStore::default(),
    }
}

fn atomic_write_history(path: &Path, json: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json).map_err(|e| e.to_string())?;
    if let Err(first_err) = fs::rename(&tmp, path) {
        std::thread::sleep(std::time::Duration::from_millis(25));
        if let Err(second_err) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("{second_err} (first attempt: {first_err})"));
        }
    }
    Ok(())
}

fn save_voice_to(path: &Path, store: &HistoryStore) -> Result<(), String> {
    let json = serde_json::to_string_pretty(store).map_err(|e| e.to_string())?;
    atomic_write_history(path, &json)
}

fn load_action_from(path: &Path) -> ActionHistoryStore {
    match fs::read_to_string(path) {
        Ok(raw) => match serde_json::from_str(&raw) {
            Ok(store) => store,
            Err(e) => {
                log::warn!("action-history: store corrupted ({e}); keeping .bak and starting empty");
                let _ = fs::write(path.with_extension("json.bak"), &raw);
                ActionHistoryStore::default()
            }
        },
        Err(_) => ActionHistoryStore::default(),
    }
}

fn save_action_to(path: &Path, store: &ActionHistoryStore) -> Result<(), String> {
    let json = serde_json::to_string_pretty(store).map_err(|e| e.to_string())?;
    atomic_write_history(path, &json)
}

pub struct HistoryManager;

/// Process-wide guard for the read-modify-write cycle on the history file.
/// Mirrors `stats.rs::STATS_LOCK`: `add` / `add_selection_original` / `delete`
/// / `clear` / `prune_expired` all do load -> mutate -> save; interleaved they can
/// lose an update (e.g. a transcription's `add` racing a history-page `delete` —
/// 0.15 audit MEDIUM). A poisoned mutex is recovered instead of panicking.
static HISTORY_LOCK: Mutex<()> = Mutex::new(());

impl HistoryManager {
    fn load() -> HistoryStore {
        load_voice_from(&history_file())
    }

    fn save(store: &HistoryStore) -> Result<(), String> {
        save_voice_to(&history_file(), store)
    }

    fn prune(items: Vec<HistoryItem>, retention_days: u32, now: u64) -> Vec<HistoryItem> {
        let mut items = items;
        prune_vec_by_retention(&mut items, now, retention_days, |i| i.timestamp);
        items
    }

    /// 语音识别历史读取入口：按配置的保留天数（`retention_days`）裁剪过期条目，
    /// 仅返回语音听写记录（过滤掉旧版 `source == Some("selection")` 选区原文快照，
    /// 保证「语音识别历史」页纯净）。`stats.rs` 累计统计读取走 [`Self::load_raw`]。
    pub fn get_all() -> Vec<HistoryItem> {
        Self::get_all_with_retention(current_retention_days())
    }

    pub fn get_all_with_retention(retention_days: u32) -> Vec<HistoryItem> {
        let _guard = HISTORY_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        Self::get_all_with_retention_at(&history_file(), retention_days, now_ms())
    }

    pub(crate) fn get_all_with_retention_at(
        path: &Path,
        retention_days: u32,
        now: u64,
    ) -> Vec<HistoryItem> {
        let mut store = load_voice_from(path);
        let pruned = prune_vec_by_retention(&mut store.items, now, retention_days, |i| i.timestamp);
        if pruned {
            if let Err(e) = save_voice_to(path, &store) {
                log::warn!("history: save after retention prune failed: {e}");
            }
        }
        let mut items: Vec<HistoryItem> = store
            .items
            .into_iter()
            .filter(|i| i.source.as_deref() != Some("selection"))
            .collect();
        items.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
        items
    }

    /// Read every stored item WITHOUT the retention prune applied by
    /// `get_all()`. Used by `stats` backfill so entries past the retention
    /// window still count toward lifetime totals.
    pub fn load_raw() -> Vec<HistoryItem> {
        let _guard = HISTORY_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        Self::load().items
    }

    pub fn add(text: String, duration_ms: Option<u64>) -> Result<HistoryItem, String> {
        let _guard = HISTORY_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let retention_days = current_retention_days();
        let mut store = Self::load();
        let ts = now_ms();
        let text: String = text.chars().take(MAX_VOICE_FIELD_CHARS).collect();
        let item = HistoryItem {
            id: new_item_id(ts),
            timestamp: ts,
            text,
            duration: duration_ms,
            source: None,
        };
        store.items.insert(0, item.clone());
        store.items = Self::prune(store.items, retention_days, ts);
        if store.items.len() > MAX_VOICE_HISTORY_ITEMS {
            store.items.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
            store.items.truncate(MAX_VOICE_HISTORY_ITEMS);
        }
        Self::save(&store)?;
        Ok(item)
    }

    /// 选区动作原文快照（保留兼容入口；新版翻译/润色/解释改由 [`ActionHistoryManager`]
    /// 记录完整原文与结果）。
    #[allow(dead_code)]
    pub fn add_selection_original(text: String) -> Result<HistoryItem, String> {
        let _guard = HISTORY_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let retention_days = current_retention_days();
        let mut store = Self::load();
        let ts = now_ms();
        let item = HistoryItem {
            id: new_item_id(ts),
            timestamp: ts,
            text,
            duration: None,
            source: Some("selection".to_string()),
        };
        store.items.insert(0, item.clone());
        store.items = Self::prune(store.items, retention_days, ts);
        Self::save(&store)?;
        Ok(item)
    }

    pub fn delete(id: &str) -> Result<bool, String> {
        let _guard = HISTORY_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let mut store = Self::load();
        let before = store.items.len();
        store.items.retain(|i| i.id != id);
        let changed = store.items.len() != before;
        if changed {
            Self::save(&store)?;
        }
        Ok(changed)
    }

    pub fn clear() -> Result<(), String> {
        let _guard = HISTORY_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        Self::save(&HistoryStore::default())
    }

    /// 按新保留天数立即裁剪语音识别历史中已过期条目（设置页修改保留天数时调用）。
    pub fn prune_expired(retention_days: u32) -> Result<bool, String> {
        let _guard = HISTORY_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        Self::prune_expired_at(&history_file(), retention_days, now_ms())
    }

    pub(crate) fn prune_expired_at(
        path: &Path,
        retention_days: u32,
        now: u64,
    ) -> Result<bool, String> {
        if !path.exists() {
            return Ok(false);
        }
        let mut store = load_voice_from(path);
        let changed = prune_vec_by_retention(&mut store.items, now, retention_days, |i| i.timestamp);
        if changed {
            save_voice_to(path, &store)?;
        }
        Ok(changed)
    }
}

/// 翻译 / 润色改写 / 解释说明历史记录管理器（独立持久化到 `voice-key-action-history.json`）。
pub struct ActionHistoryManager;

static ACTION_HISTORY_LOCK: Mutex<()> = Mutex::new(());

impl ActionHistoryManager {
    fn path() -> PathBuf {
        action_history_file()
    }

    /// 写入一条带来源与 Token 消耗元数据的 AI 动作历史。
    pub fn add_with_meta(
        kind: ActionHistoryKind,
        original: String,
        result: String,
        target_language: Option<String>,
        source: Option<ActionSource>,
        usage: Option<ActionTokenUsage>,
    ) -> Result<ActionHistoryItem, String> {
        let retention_days = current_retention_days();
        Self::add_with_meta_in(
            &Self::path(),
            kind,
            original,
            result,
            target_language,
            source,
            usage,
            retention_days,
            now_ms(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_with_meta_in(
        path: &Path,
        kind: ActionHistoryKind,
        original: String,
        result: String,
        target_language: Option<String>,
        source: Option<ActionSource>,
        usage: Option<ActionTokenUsage>,
        retention_days: u32,
        now: u64,
    ) -> Result<ActionHistoryItem, String> {
        if original.trim().is_empty() {
            return Err("历史记录原文为空，已跳过写入。".into());
        }
        if result.trim().is_empty() {
            return Err("历史记录结果为空，已跳过写入。".into());
        }
        let original: String = original.chars().take(MAX_ACTION_FIELD_CHARS).collect();
        let result: String = result.chars().take(MAX_ACTION_FIELD_CHARS).collect();
        let target_language = target_language
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(64).collect());

        let _guard = ACTION_HISTORY_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut store = load_action_from(path);
        prune_vec_by_retention(&mut store.items, now, retention_days, |i| i.timestamp);

        let item = ActionHistoryItem {
            id: new_item_id(now),
            kind,
            timestamp: now,
            original,
            result,
            target_language,
            source,
            usage,
        };
        store.items.insert(0, item.clone());
        // 按时间降序稳定排列，保证每类封顶永远保留最新条目而非文件中靠前的旧项。
        store.items.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));

        // 每类独立封顶，防止永久保留模式下无限增长。
        let mut kind_counts = [0usize; 3];
        store.items.retain(|existing| {
            let idx = match existing.kind {
                ActionHistoryKind::Translate => 0,
                ActionHistoryKind::Polish => 1,
                ActionHistoryKind::Explain => 2,
            };
            if kind_counts[idx] < MAX_ACTION_ITEMS_PER_KIND {
                kind_counts[idx] += 1;
                true
            } else {
                false
            }
        });

        save_action_to(path, &store)?;
        Ok(item)
    }

    #[allow(clippy::too_many_arguments, dead_code)]
    pub(crate) fn add_in(
        path: &Path,
        kind: ActionHistoryKind,
        original: String,
        result: String,
        target_language: Option<String>,
        retention_days: u32,
        now: u64,
    ) -> Result<ActionHistoryItem, String> {
        Self::add_with_meta_in(
            path,
            kind,
            original,
            result,
            target_language,
            None,
            None,
            retention_days,
            now,
        )
    }

    /// 读取全部未裁剪的 AI 动作历史（供 `stats.rs` 升级后一次性回填累计统计使用）。
    pub fn load_raw() -> Vec<ActionHistoryItem> {
        Self::load_raw_at(&Self::path())
    }

    pub(crate) fn load_raw_at(path: &Path) -> Vec<ActionHistoryItem> {
        let _guard = ACTION_HISTORY_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !path.exists() {
            return Vec::new();
        }
        load_action_from(path).items
    }

    /// 读取指定类别（translate / polish / explain）的历史记录，按保留天数裁剪后返回。
    pub fn get_by_kind(kind: ActionHistoryKind, retention_days: u32) -> Result<Vec<ActionHistoryItem>, String> {
        Self::get_by_kind_at(&Self::path(), kind, retention_days, now_ms())
    }

    pub(crate) fn get_by_kind_at(
        path: &Path,
        kind: ActionHistoryKind,
        retention_days: u32,
        now: u64,
    ) -> Result<Vec<ActionHistoryItem>, String> {
        let _guard = ACTION_HISTORY_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut store = load_action_from(path);
        let pruned = prune_vec_by_retention(&mut store.items, now, retention_days, |i| i.timestamp);
        if pruned {
            if let Err(e) = save_action_to(path, &store) {
                log::warn!("action-history: save after retention prune failed: {e}");
            }
        }
        let mut items: Vec<ActionHistoryItem> = store
            .items
            .into_iter()
            .filter(|i| i.kind == kind)
            .collect();
        items.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
        Ok(items)
    }

    /// 删除指定类别下的单条历史记录（同时校验 `kind` 与 `id`）。
    pub fn delete(kind: ActionHistoryKind, id: &str) -> Result<bool, String> {
        Self::delete_in(&Self::path(), kind, id)
    }

    pub(crate) fn delete_in(path: &Path, kind: ActionHistoryKind, id: &str) -> Result<bool, String> {
        let _guard = ACTION_HISTORY_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut store = load_action_from(path);
        let before = store.items.len();
        store.items.retain(|i| !(i.kind == kind && i.id == id));
        let changed = store.items.len() != before;
        if changed {
            save_action_to(path, &store)?;
        }
        Ok(changed)
    }

    /// 清空指定类别的历史记录（绝不影响其余类别的历史记录）。
    pub fn clear_kind(kind: ActionHistoryKind) -> Result<(), String> {
        Self::clear_kind_in(&Self::path(), kind)
    }

    pub(crate) fn clear_kind_in(path: &Path, kind: ActionHistoryKind) -> Result<(), String> {
        let _guard = ACTION_HISTORY_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !path.exists() {
            return Ok(());
        }
        let mut store = load_action_from(path);
        let before = store.items.len();
        store.items.retain(|i| i.kind != kind);
        if store.items.len() != before {
            save_action_to(path, &store)?;
        }
        Ok(())
    }

    /// 按新保留天数立即裁剪全部 AI 动作历史（翻译 / 润色 / 解释说明共用）。
    pub fn prune_expired(retention_days: u32) -> Result<bool, String> {
        Self::prune_expired_at(&Self::path(), retention_days, now_ms())
    }

    pub(crate) fn prune_expired_at(
        path: &Path,
        retention_days: u32,
        now: u64,
    ) -> Result<bool, String> {
        let _guard = ACTION_HISTORY_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !path.exists() {
            return Ok(false);
        }
        let mut store = load_action_from(path);
        let changed = prune_vec_by_retention(&mut store.items, now, retention_days, |i| i.timestamp);
        if changed {
            save_action_to(path, &store)?;
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY_MS: u64 = 24 * 60 * 60 * 1000;

    fn temp_history_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "vk-action-history-test-{}-{}",
            name,
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);
        dir.join("voice-key-action-history.json")
    }

    #[test]
    fn duration_serializes_as_duration_ms() {
        let item = HistoryItem {
            id: "1".into(),
            timestamp: 0,
            text: "hello".into(),
            duration: Some(1500),
            source: None,
        };
        let json = serde_json::to_value(&item).expect("serialize");
        // Frontend reads `item.duration` in milliseconds; must NOT be durationMs.
        assert_eq!(json.get("duration"), Some(&serde_json::json!(1500)));
        assert!(json.get("durationMs").is_none());
    }

    #[test]
    fn legacy_item_without_duration_deserializes_to_none() {
        let raw = r#"{"id":"1","timestamp":0,"text":"hello"}"#;
        let item: HistoryItem = serde_json::from_str(raw).expect("deserialize legacy");
        assert_eq!(item.duration, None);
    }

    #[test]
    fn duration_none_is_omitted_from_json() {
        let item = HistoryItem {
            id: "1".into(),
            timestamp: 0,
            text: "hello".into(),
            duration: None,
            source: None,
        };
        let json = serde_json::to_value(&item).expect("serialize");
        assert!(json.get("duration").is_none());
    }

    #[test]
    fn retention_cutoff_and_prune_respect_zero_forever_and_days() {
        let now = 1_800_000_000_000u64;
        assert_eq!(retention_cutoff_ms(now, 0), None);
        assert_eq!(retention_cutoff_ms(now, 30), Some(now - 30 * DAY_MS));

        // 0 = 永久保留：不裁剪任何条目。
        let mut items = vec![
            (now - 400 * DAY_MS, "very old"),
            (now - 10 * DAY_MS, "recent"),
        ];
        assert!(!prune_vec_by_retention(&mut items, now, 0, |x| x.0));
        assert_eq!(items.len(), 2);

        // 30 天：400 天前的被清掉，10 天前的留下。
        assert!(prune_vec_by_retention(&mut items, now, 30, |x| x.0));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].1, "recent");

        // 默认常量保持 90 天。
        assert_eq!(crate::config::DEFAULT_HISTORY_RETENTION_DAYS, 90);
    }

    #[test]
    fn voice_history_prune_and_filter_exclude_legacy_selection_originals() {
        let now = 1_800_000_000_000u64;
        let raw = vec![
            HistoryItem {
                id: "v1".into(),
                timestamp: now - 5 * DAY_MS,
                text: "语音听写内容".into(),
                duration: Some(2000),
                source: None,
            },
            HistoryItem {
                id: "s1".into(),
                timestamp: now - 2 * DAY_MS,
                text: "旧版选区原文".into(),
                duration: None,
                source: Some("selection".into()),
            },
            HistoryItem {
                id: "v-old".into(),
                timestamp: now - 40 * DAY_MS,
                text: "过期语音".into(),
                duration: Some(1000),
                source: None,
            },
        ];
        let pruned = HistoryManager::prune(raw, 30, now);
        assert_eq!(pruned.len(), 2);
        let voice_only: Vec<_> = pruned
            .into_iter()
            .filter(|i| i.source.as_deref() != Some("selection"))
            .map(|i| i.id)
            .collect();
        assert_eq!(voice_only, vec!["v1".to_string()]);
    }

    #[test]
    fn action_history_crud_kind_isolation_and_retention() {
        let path = temp_history_file("crud");
        let now = 1_800_000_000_000u64;

        let t1 = ActionHistoryManager::add_in(
            &path,
            ActionHistoryKind::Translate,
            "hello".into(),
            "你好".into(),
            Some("chinese".into()),
            90,
            now - 10 * DAY_MS,
        )
        .unwrap();
        let p1 = ActionHistoryManager::add_in(
            &path,
            ActionHistoryKind::Polish,
            "very good".into(),
            "excellent".into(),
            None,
            90,
            now - 5 * DAY_MS,
        )
        .unwrap();
        let e1 = ActionHistoryManager::add_in(
            &path,
            ActionHistoryKind::Explain,
            "async/await".into(),
            "异步语法糖".into(),
            None,
            90,
            now - 40 * DAY_MS,
        )
        .unwrap();

        // 按类别分别读取，互不混杂。
        let translates =
            ActionHistoryManager::get_by_kind_at(&path, ActionHistoryKind::Translate, 90, now)
                .unwrap();
        assert_eq!(translates.len(), 1);
        assert_eq!(translates[0].id, t1.id);
        assert_eq!(translates[0].target_language.as_deref(), Some("chinese"));

        let polishes =
            ActionHistoryManager::get_by_kind_at(&path, ActionHistoryKind::Polish, 90, now).unwrap();
        assert_eq!(polishes.len(), 1);
        assert_eq!(polishes[0].id, p1.id);

        // 永久保留（0 天）时 40 天前的解释说明仍可读取。
        let explains_forever =
            ActionHistoryManager::get_by_kind_at(&path, ActionHistoryKind::Explain, 0, now)
                .unwrap();
        assert_eq!(explains_forever.len(), 1);
        assert_eq!(explains_forever[0].id, e1.id);

        // 将保留天数改为 30 天 → 40 天前的解释说明被自动清理，其余保留。
        assert!(ActionHistoryManager::prune_expired_at(&path, 30, now).unwrap());
        assert!(
            ActionHistoryManager::get_by_kind_at(&path, ActionHistoryKind::Explain, 30, now)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            ActionHistoryManager::get_by_kind_at(&path, ActionHistoryKind::Translate, 30, now)
                .unwrap()
                .len(),
            1
        );

        // 清空翻译历史绝不影响润色历史。
        ActionHistoryManager::clear_kind_in(&path, ActionHistoryKind::Translate).unwrap();
        assert!(
            ActionHistoryManager::get_by_kind_at(&path, ActionHistoryKind::Translate, 30, now)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            ActionHistoryManager::get_by_kind_at(&path, ActionHistoryKind::Polish, 30, now)
                .unwrap()
                .len(),
            1
        );

        // 删除单条润色记录。
        assert!(ActionHistoryManager::delete_in(&path, ActionHistoryKind::Polish, &p1.id).unwrap());
        assert!(
            ActionHistoryManager::get_by_kind_at(&path, ActionHistoryKind::Polish, 30, now)
                .unwrap()
                .is_empty()
        );

        // 空原文或空结果拒绝写入。
        assert!(ActionHistoryManager::add_in(
            &path,
            ActionHistoryKind::Explain,
            "   ".into(),
            "有效结果".into(),
            None,
            90,
            now,
        )
        .is_err());
        assert!(ActionHistoryManager::add_in(
            &path,
            ActionHistoryKind::Explain,
            "x".into(),
            "   ".into(),
            None,
            90,
            now,
        )
        .is_err());

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn action_history_kind_parse_is_case_insensitive_and_rejects_unknown() {
        assert_eq!(
            ActionHistoryKind::parse("translate"),
            Ok(ActionHistoryKind::Translate)
        );
        assert_eq!(
            ActionHistoryKind::parse(" Polish "),
            Ok(ActionHistoryKind::Polish)
        );
        assert_eq!(
            ActionHistoryKind::parse("EXPLAIN"),
            Ok(ActionHistoryKind::Explain)
        );
        assert!(ActionHistoryKind::parse("voice").is_err());
        assert!(ActionHistoryKind::parse("").is_err());
    }

    #[test]
    fn clear_kind_on_missing_file_does_not_create_empty_file() {
        let path = temp_history_file("missing-clear");
        assert!(!path.exists());
        ActionHistoryManager::clear_kind_in(&path, ActionHistoryKind::Translate).unwrap();
        assert!(!path.exists());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn voice_history_on_disk_prune_and_forever_retention() {
        let path = temp_history_file("voice-disk");
        let now = 1_800_000_000_000u64;
        let store = HistoryStore {
            items: vec![
                HistoryItem {
                    id: "v-new".into(),
                    timestamp: now - 3 * DAY_MS,
                    text: "今天说的话".into(),
                    duration: Some(2500),
                    source: None,
                },
                HistoryItem {
                    id: "v-old".into(),
                    timestamp: now - 45 * DAY_MS,
                    text: "很久以前说的话".into(),
                    duration: Some(1200),
                    source: None,
                },
                HistoryItem {
                    id: "s-old".into(),
                    timestamp: now - 1 * DAY_MS,
                    text: "旧版选区原文".into(),
                    duration: None,
                    source: Some("selection".into()),
                },
            ],
        };
        save_voice_to(&path, &store).unwrap();

        // 永久保留（0 天）：保留全部语音听写，过滤旧版选区原文。
        let all_forever = HistoryManager::get_all_with_retention_at(&path, 0, now);
        assert_eq!(
            all_forever.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
            vec!["v-new", "v-old"]
        );

        // 改为 30 天：45 天前的记录被裁剪落盘，1 天前的旧选区原文不出现在语音识别历史。
        assert!(HistoryManager::prune_expired_at(&path, 30, now).unwrap());
        let after_30 = HistoryManager::get_all_with_retention_at(&path, 30, now);
        assert_eq!(
            after_30.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
            vec!["v-new"]
        );

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn action_history_sorts_descending_and_backs_up_corrupted_file() {
        let path = temp_history_file("sort-and-bak");
        let now = 1_800_000_000_000u64;

        // Out-of-order writes still return newest-first.
        let older = ActionHistoryManager::add_in(
            &path,
            ActionHistoryKind::Translate,
            "first".into(),
            "一".into(),
            None,
            90,
            now - 10_000,
        )
        .unwrap();
        let newer = ActionHistoryManager::add_in(
            &path,
            ActionHistoryKind::Translate,
            "second".into(),
            "二".into(),
            None,
            90,
            now,
        )
        .unwrap();
        let list =
            ActionHistoryManager::get_by_kind_at(&path, ActionHistoryKind::Translate, 90, now)
                .unwrap();
        assert_eq!(
            list.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
            vec![newer.id.as_str(), older.id.as_str()]
        );

        // Corrupt JSON is backed up to .bak instead of silently discarded.
        fs::write(&path, "{corrupted").unwrap();
        let recovered = ActionHistoryManager::load_raw_at(&path);
        assert!(recovered.is_empty());
        assert_eq!(
            fs::read_to_string(path.with_extension("json.bak")).unwrap(),
            "{corrupted"
        );
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
