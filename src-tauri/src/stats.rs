//! Lifetime dictation statistics, persisted independently from history.
//!
//! Home-page stats (cumulative totals, today, last-N-days window, active days,
//! peak day) must survive history deletion and the 90-day retention prune, so
//! they live in their own file (`voice-key-stats.json`) and only ever grow.
//! Each `daily` entry keeps sessions / characters / audio per local day; the
//! frontend sums the last N day keys for its "recent" window instead of
//! re-aggregating (deletable) history. Trend charts still read history directly.
//! `hourly` keeps characters per local hour-of-day (24 buckets) for the
//! activity heatmap. DICTATION ONLY: history items with `source: "selection"`
//! (selection-action originals) are never counted here — backfills filter them
//! to match the live `record_add` path.
//!
//! Backfill window caveat: history pruning runs on WRITE (`HistoryManager::
//! add`), so `load_raw()` can only ever return items still inside
//! `HISTORY_RETENTION_DAYS`. Both backfills therefore re-seed from at most the
//! retained window; the store's "never shrinks afterwards" guarantee starts
//! once seeded.
//!
//! Character counting MUST stay aligned with the frontend
//! `src/lib/stats.ts` `countCharacters`: strip every whitespace char, then
//! count the remaining characters.

use crate::config::stats_file;
use crate::history::{
    ActionHistoryItem, ActionHistoryKind, ActionSource, HistoryItem, HistoryManager,
};
use chrono::{Local, TimeZone, Timelike};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

const STATS_VERSION: u32 = 4;
/// Minimum version whose `hourly` heatmap buckets are already backfilled.
/// Kept separate from [`STATS_VERSION`] so future schema bumps (e.g. adding
/// `actions`) NEVER wipe an already-migrated v3 user's lifetime `hourly`
/// buckets by re-running `backfill_hourly` against pruned/deleted history.
const HOURLY_BACKFILL_VERSION: u32 = 3;

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StatsTotals {
    /// Recognized transcripts ever recorded (one per successful session).
    pub sessions: u64,
    /// Lifetime characters (whitespace excluded, see `count_characters`).
    pub characters: u64,
    /// Lifetime audio duration in milliseconds (unknown duration counts 0).
    pub audio_ms: u64,
}

/// Per-day aggregate. The legacy v1 stats file stored a bare character count
/// per day (`"2026-01-01": 123`); [`DayStats`] deserializes BOTH that number and
/// the current object shape, so an old file is read without failing the whole
/// parse (which `load_from` would silently swallow into a fresh default,
/// wiping lifetime totals). Migrated legacy days keep their character count but
/// have `sessions` / `audio` of 0 — that data was never recorded.
#[derive(Debug, Default, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DayStats {
    /// Recognized transcripts that day.
    pub sessions: u64,
    /// Characters recognized that day (whitespace excluded, see `count_characters`).
    pub characters: u64,
    /// Audio duration that day in milliseconds (unknown duration counts 0).
    pub audio_ms: u64,
}

impl<'de> Deserialize<'de> for DayStats {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        /// Current on-disk shape; fields optional for forward compatibility.
        #[derive(Default, Deserialize)]
        #[serde(rename_all = "camelCase", default)]
        struct Current {
            sessions: u64,
            characters: u64,
            audio_ms: u64,
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Compat {
            /// v1: a bare character count for the day.
            Legacy(u64),
            Current(Current),
        }
        Ok(match Compat::deserialize(deserializer)? {
            Compat::Legacy(characters) => DayStats {
                sessions: 0,
                characters,
                audio_ms: 0,
            },
            Compat::Current(c) => DayStats {
                sessions: c.sessions,
                characters: c.characters,
                audio_ms: c.audio_ms,
            },
        })
    }
}

/// 单类 AI 工具（翻译 / 润色 / 解释说明）的累计统计。
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ActionKindTotals {
    /// 总调用次数（含快捷 Hub、快捷键与语音润色/翻译）。
    pub calls: u64,
    /// 快捷 Hub 区调用次数。
    pub hub_calls: u64,
    /// 累计处理原文字符数（非空白，见 `count_characters`）。
    pub characters: u64,
    /// 累计消耗 Token 总数（全部来源）。
    pub total_tokens: u64,
    /// 快捷 Hub 区累计消耗 Token 总数。
    pub hub_tokens: u64,
    /// 累计输入 Token 数（全部来源）。
    pub prompt_tokens: u64,
    /// 累计输出 Token 数（全部来源）。
    pub completion_tokens: u64,
    /// 快捷 Hub 区累计输入 Token 数。
    pub hub_prompt_tokens: u64,
    /// 快捷 Hub 区累计输出 Token 数。
    pub hub_completion_tokens: u64,
    /// 其中按本地估算计入 Token 的调用次数。
    pub estimated_calls: u64,
}

/// AI 工具按本地日历日聚合（次数 + Token 消耗）。
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DailyActionStats {
    pub translate_calls: u64,
    pub polish_calls: u64,
    pub explain_calls: u64,
    pub translate_tokens: u64,
    pub polish_tokens: u64,
    pub explain_tokens: u64,
    pub hub_calls: u64,
    pub hub_tokens: u64,
    pub total_tokens: u64,
    pub characters: u64,
}

/// AI 工具箱（翻译 / 润色 / 解释说明）独立累计统计存储段。
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ActionStatsStore {
    pub translate: ActionKindTotals,
    pub polish: ActionKindTotals,
    pub explain: ActionKindTotals,
    /// 本地小时 `0..=23` -> AI 工具调用次数（供活跃时段热力图按「工具次数」维度查看）。
    pub hourly_calls: BTreeMap<u8, u64>,
    /// 本地日键 `YYYY-MM-DD` -> 当日各工具调用次数与 Token 消耗。
    pub daily: BTreeMap<String, DailyActionStats>,
    /// 历史动作记录一次性回填标记（升级后首启从已有动作历史补种，此后只增不减）。
    pub backfilled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StatsStore {
    /// Schema version of the stats file. Field-level default is `0` (not
    /// [`STATS_VERSION`]) so a hand-edited / truncated file with the field
    /// stripped still takes the pre-v3 migration path instead of silently
    /// skipping it forever; fresh in-memory stores use [`StatsStore::default`].
    #[serde(default = "default_stats_version")]
    pub version: u32,
    /// One-shot flag: lifetime totals were seeded from the raw history file.
    /// Once true, history deletion / retention pruning can never change totals.
    pub backfilled: bool,
    pub totals: StatsTotals,
    /// Local day key `YYYY-MM-DD` -> per-day stats. Active days = `daily.len()`;
    /// peak day = the max `characters` entry. BTreeMap keeps JSON output ordered
    /// oldest -> newest, so the frontend (and the peak tie-break below) sees a
    /// deterministic, chronologically sorted map.
    pub daily: BTreeMap<String, DayStats>,
    /// Local hour-of-day `0..=23` -> lifetime characters recognized in that
    /// hour (heatmap input). Absent hours simply have no count; BTreeMap keeps
    /// the JSON ordered 0 -> 23.
    pub hourly: BTreeMap<u8, u64>,
    /// AI 工具箱（翻译 / 润色 / 解释说明）调用次数与 Token 消耗独立累计统计。
    #[serde(default)]
    pub actions: ActionStatsStore,
}

/// serde fallback for a MISSING `version` field (container `default` would
/// otherwise take [`StatsStore::default`] and stamp the current version).
fn default_stats_version() -> u32 {
    0
}

impl Default for StatsStore {
    fn default() -> Self {
        Self {
            version: STATS_VERSION,
            backfilled: false,
            totals: StatsTotals::default(),
            daily: BTreeMap::new(),
            hourly: BTreeMap::new(),
            actions: ActionStatsStore::default(),
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Same rule as the frontend `countCharacters` (`src/lib/stats.ts:21`): drop
/// every whitespace character, then count what remains.
pub fn count_characters(text: &str) -> u64 {
    text.chars().filter(|c| !c.is_whitespace()).count() as u64
}

/// Local calendar day for an epoch-ms timestamp as `YYYY-MM-DD`, matching the
/// frontend `buildDateKey` (local time, zero-padded). Falls back to the
/// earliest occurrence on DST fall-back ambiguous hours so historical records
/// never jump to "now".
fn local_datetime(timestamp: u64) -> chrono::DateTime<Local> {
    let ms = i64::try_from(timestamp).unwrap_or(i64::MAX);
    let mapped = Local.timestamp_millis_opt(ms);
    mapped
        .single()
        .or_else(|| mapped.earliest())
        .unwrap_or_else(Local::now)
}

fn day_key(timestamp: u64) -> String {
    local_datetime(timestamp).format("%Y-%m-%d").to_string()
}

/// Local hour-of-day `0..=23` for an epoch-ms timestamp, from the SAME local
/// conversion as [`day_key`] so heatmap buckets and day buckets never disagree
/// around midnight.
fn hour_of(timestamp: u64) -> u8 {
    local_datetime(timestamp).hour() as u8
}

fn atomic_write_stats(path: &Path, json: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json).map_err(|e| e.to_string())?;
    if let Err(first_err) = fs::rename(&tmp, path) {
        // Windows AV / indexer can briefly hold the destination handle; retry once.
        std::thread::sleep(std::time::Duration::from_millis(25));
        if let Err(second_err) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("{second_err} (first attempt: {first_err})"));
        }
    }
    Ok(())
}

pub struct StatsManager;

/// Process-wide guard for the read-modify-write cycle on the stats file.
///
/// `get()` (first run triggers the backfill and persists it) and
/// `record_add_at_in()` (a transcription just finished) both do
/// load -> mutate -> save; interleaved they can lose an accumulation. Every
/// full sequence runs under this lock. A poisoned mutex is recovered instead
/// of panicking: the authoritative data is on disk, not in the guard.
///
/// Lock ordering invariant: `STATS_LOCK` is NEVER held while acquiring
/// `HISTORY_LOCK` or `ACTION_HISTORY_LOCK`. Live entry points load raw history
/// OUTSIDE `STATS_LOCK` (and only when a backfill is actually needed).
static STATS_LOCK: Mutex<()> = Mutex::new(());

impl StatsManager {
    fn load_from(path: &Path) -> StatsStore {
        match fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str(&raw) {
                Ok(store) => store,
                Err(e) => {
                    log::warn!("stats: store corrupted ({e}); backing up to .bak and starting fresh");
                    let _ = fs::write(path.with_extension("json.bak"), &raw);
                    StatsStore::default()
                }
            },
            Err(_) => StatsStore::default(),
        }
    }

    fn save_to(path: &Path, store: &StatsStore) -> Result<(), String> {
        let json = serde_json::to_string_pretty(store).map_err(|e| e.to_string())?;
        atomic_write_stats(path, &json)
    }

    /// Fold one successful transcript into the store.
    fn accumulate(store: &mut StatsStore, text: &str, duration_ms: Option<u64>, timestamp: u64) {
        let chars = count_characters(text);
        let audio_ms = duration_ms.unwrap_or(0);
        store.totals.sessions = store.totals.sessions.saturating_add(1);
        store.totals.characters = store.totals.characters.saturating_add(chars);
        store.totals.audio_ms = store.totals.audio_ms.saturating_add(audio_ms);
        let day = store.daily.entry(day_key(timestamp)).or_default();
        day.sessions = day.sessions.saturating_add(1);
        day.characters = day.characters.saturating_add(chars);
        day.audio_ms = day.audio_ms.saturating_add(audio_ms);
        let hour_entry = store.hourly.entry(hour_of(timestamp)).or_default();
        *hour_entry = hour_entry.saturating_add(chars);
    }

    /// Fold one successful AI tool action (translate / polish / explain) into the store.
    pub(crate) fn accumulate_action(
        store: &mut StatsStore,
        kind: ActionHistoryKind,
        source: Option<ActionSource>,
        original: &str,
        usage: crate::llm::LlmUsage,
        timestamp: u64,
    ) {
        if original.trim().is_empty() {
            return;
        }
        let is_hub = source == Some(ActionSource::Hub);
        let chars = count_characters(original);
        let kind_totals = match kind {
            ActionHistoryKind::Translate => &mut store.actions.translate,
            ActionHistoryKind::Polish => &mut store.actions.polish,
            ActionHistoryKind::Explain => &mut store.actions.explain,
        };
        kind_totals.calls = kind_totals.calls.saturating_add(1);
        if is_hub {
            kind_totals.hub_calls = kind_totals.hub_calls.saturating_add(1);
            kind_totals.hub_prompt_tokens = kind_totals
                .hub_prompt_tokens
                .saturating_add(usage.prompt_tokens);
            kind_totals.hub_completion_tokens = kind_totals
                .hub_completion_tokens
                .saturating_add(usage.completion_tokens);
            kind_totals.hub_tokens = kind_totals.hub_tokens.saturating_add(usage.total_tokens);
        }
        kind_totals.characters = kind_totals.characters.saturating_add(chars);
        kind_totals.prompt_tokens = kind_totals
            .prompt_tokens
            .saturating_add(usage.prompt_tokens);
        kind_totals.completion_tokens = kind_totals
            .completion_tokens
            .saturating_add(usage.completion_tokens);
        kind_totals.total_tokens = kind_totals.total_tokens.saturating_add(usage.total_tokens);
        if usage.estimated && usage.total_tokens > 0 {
            kind_totals.estimated_calls = kind_totals.estimated_calls.saturating_add(1);
        }

        let hour_entry = store.actions.hourly_calls.entry(hour_of(timestamp)).or_default();
        *hour_entry = hour_entry.saturating_add(1);

        let day = store.actions.daily.entry(day_key(timestamp)).or_default();
        day.characters = day.characters.saturating_add(chars);
        day.total_tokens = day.total_tokens.saturating_add(usage.total_tokens);
        if is_hub {
            day.hub_calls = day.hub_calls.saturating_add(1);
            day.hub_tokens = day.hub_tokens.saturating_add(usage.total_tokens);
        }
        match kind {
            ActionHistoryKind::Translate => {
                day.translate_calls = day.translate_calls.saturating_add(1);
                day.translate_tokens = day.translate_tokens.saturating_add(usage.total_tokens);
            }
            ActionHistoryKind::Polish => {
                day.polish_calls = day.polish_calls.saturating_add(1);
                day.polish_tokens = day.polish_tokens.saturating_add(usage.total_tokens);
            }
            ActionHistoryKind::Explain => {
                day.explain_calls = day.explain_calls.saturating_add(1);
                day.explain_tokens = day.explain_tokens.saturating_add(usage.total_tokens);
            }
        }
    }

    /// One-shot seeding of `actions` from existing action-history records on upgrade.
    /// Idempotent: returns `false` and changes nothing once `actions.backfilled` is true.
    pub fn backfill_actions_from_history(
        store: &mut StatsStore,
        action_items: &[ActionHistoryItem],
    ) -> bool {
        if store.actions.backfilled {
            return false;
        }
        for item in action_items {
            let usage = item
                .usage
                .map(|u| crate::llm::LlmUsage {
                    prompt_tokens: u.prompt_tokens,
                    completion_tokens: u.completion_tokens,
                    total_tokens: u.total_tokens,
                    estimated: u.estimated,
                })
                .unwrap_or_default();
            Self::accumulate_action(
                store,
                item.kind,
                item.source,
                &item.original,
                usage,
                item.timestamp,
            );
        }
        store.actions.backfilled = true;
        true
    }

    /// One-shot seeding from the RAW history items (pass `HistoryManager::
    /// load_raw()`, which unlike `get_all()` does NOT apply a read-time prune;
    /// contents are still bounded by the write-time retention prune, see the
    /// module header), so entries past the retention window still count when
    /// they are on disk. Selection-action originals (`source: "selection"`)
    /// are skipped — they enter history for undo/traceability but never pass
    /// through `record_add`, and the backfill must not inflate dictation stats.
    ///
    /// Idempotent: returns `false` and changes nothing once `backfilled` is
    /// true; returns `true` when it actually seeded (caller should persist).
    pub fn backfill_from_history(store: &mut StatsStore, items: &[HistoryItem]) -> bool {
        if store.backfilled {
            return false;
        }
        for item in items {
            if item.source.as_deref() == Some("selection") {
                continue;
            }
            Self::accumulate(store, &item.text, item.duration, item.timestamp);
        }
        store.backfilled = true;
        true
    }

    /// One-shot migration for pre-v3 files: rebuild the `hourly` heatmap
    /// buckets from the RAW history items (see [`backfill_from_history`] for
    /// the retention-window caveat and the selection-item filter). Runs AFTER
    /// [`backfill_from_history`]: that path also folds hourly through
    /// `accumulate`, so this must CLEAR and re-fold rather than add, or a
    /// not-yet-backfilled v2 file would double-count. Returns `true` when it
    /// migrated (caller should persist).
    ///
    /// Idempotent across all future schema versions (`version >= 3`): once
    /// `hourly` has been seeded at v3, bumping [`STATS_VERSION`] (e.g. v3 -> v4
    /// adding `actions`) NEVER clears or rebuilds `hourly`, so history deletion
    /// or retention pruning cannot wipe lifetime hourly buckets.
    pub fn backfill_hourly(store: &mut StatsStore, items: &[HistoryItem]) -> bool {
        if store.version >= HOURLY_BACKFILL_VERSION {
            return false;
        }
        store.hourly.clear();
        for item in items {
            if item.source.as_deref() == Some("selection") {
                continue;
            }
            let hour_entry = store.hourly.entry(hour_of(item.timestamp)).or_default();
            *hour_entry = hour_entry.saturating_add(count_characters(&item.text));
        }
        store.version = STATS_VERSION;
        true
    }

    #[cfg(test)]
    fn load_or_backfill_from(path: &Path, raw_items: &[HistoryItem]) -> StatsStore {
        Self::load_or_backfill_all_from(path, raw_items, &[])
    }

    fn apply_backfills(
        store: &mut StatsStore,
        raw_items: Option<&[HistoryItem]>,
        raw_action_items: Option<&[ActionHistoryItem]>,
    ) -> bool {
        let mut dirty = false;
        if !store.backfilled {
            if let Some(items) = raw_items {
                dirty |= Self::backfill_from_history(store, items);
            }
        }
        if store.version < HOURLY_BACKFILL_VERSION {
            if let Some(items) = raw_items {
                dirty |= Self::backfill_hourly(store, items);
            } else if store.version < STATS_VERSION {
                store.version = STATS_VERSION;
                dirty = true;
            }
        } else if store.version < STATS_VERSION {
            store.version = STATS_VERSION;
            dirty = true;
        }
        if !store.actions.backfilled {
            if let Some(action_items) = raw_action_items {
                dirty |= Self::backfill_actions_from_history(store, action_items);
            }
        }
        dirty
    }

    #[cfg(test)]
    fn load_or_backfill_all_from(
        path: &Path,
        raw_items: &[HistoryItem],
        raw_action_items: &[ActionHistoryItem],
    ) -> StatsStore {
        let mut store = Self::load_from(path);
        let dirty = Self::apply_backfills(&mut store, Some(raw_items), Some(raw_action_items));
        if dirty {
            if let Err(e) = Self::save_to(path, &store) {
                log::warn!("stats backfill save failed: {e}");
            }
        }
        store
    }

    /// Live load-or-backfill that avoids holding `STATS_LOCK` while acquiring
    /// `HISTORY_LOCK` / `ACTION_HISTORY_LOCK` and skips reading history files
    /// altogether once backfills have already completed.
    fn load_or_backfill_live(path: &Path) -> StatsStore {
        // Fast path: store already backfilled at current schema version.
        let (need_voice, need_actions) = {
            let _guard = STATS_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
            let mut store = Self::load_from(path);
            let need_voice = !store.backfilled || store.version < HOURLY_BACKFILL_VERSION;
            let need_actions = !store.actions.backfilled;
            if !need_voice && !need_actions {
                if store.version < STATS_VERSION {
                    store.version = STATS_VERSION;
                    if let Err(e) = Self::save_to(path, &store) {
                        log::warn!("stats version bump save failed: {e}");
                    }
                }
                return store;
            }
            (need_voice, need_actions)
        };
        // Load needed raw histories OUTSIDE `STATS_LOCK` to prevent lock nesting.
        let voice_raw = need_voice.then(HistoryManager::load_raw);
        let action_raw = need_actions.then(crate::history::ActionHistoryManager::load_raw);
        // Re-acquire `STATS_LOCK` and re-check flags before applying backfills.
        let _guard = STATS_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let mut store = Self::load_from(path);
        let dirty = Self::apply_backfills(&mut store, voice_raw.as_deref(), action_raw.as_deref());
        if dirty {
            if let Err(e) = Self::save_to(path, &store) {
                log::warn!("stats backfill save failed: {e}");
            }
        }
        store
    }

    /// Current lifetime stats. Self-heals: when the stats file is missing but
    /// history exists (first run / deleted stats file), it backfills once.
    ///
    /// Serialized by [`STATS_LOCK`]; raw history is loaded outside the lock only
    /// when a backfill is actually required.
    pub fn get() -> StatsStore {
        Self::load_or_backfill_live(&stats_file())
    }

    /// Record one successful transcription into lifetime stats.
    ///
    /// ORDERING: call this BEFORE `HistoryManager::add` for the same item.
    /// On first run the backfill seeds totals from raw history; if the new
    /// item were already in history at that point it would be counted twice.
    pub fn record_add(text: &str, duration_ms: Option<u64>) -> Result<(), String> {
        Self::record_add_at(text, duration_ms, now_ms())
    }

    pub fn record_add_at(
        text: &str,
        duration_ms: Option<u64>,
        timestamp: u64,
    ) -> Result<(), String> {
        let path = stats_file();
        let (need_voice, need_actions) = {
            let _guard = STATS_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
            let probe = Self::load_from(&path);
            (
                !probe.backfilled || probe.version < HOURLY_BACKFILL_VERSION,
                !probe.actions.backfilled,
            )
        };
        let raw_items = need_voice.then(HistoryManager::load_raw);
        let raw_action_items = need_actions.then(crate::history::ActionHistoryManager::load_raw);

        let _guard = STATS_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let mut store = Self::load_from(&path);
        let _ = Self::apply_backfills(&mut store, raw_items.as_deref(), raw_action_items.as_deref());
        Self::accumulate(&mut store, text, duration_ms, timestamp);
        Self::save_to(&path, &store)
    }

    #[cfg(test)]
    fn record_add_at_in(
        path: &Path,
        raw_items: &[HistoryItem],
        text: &str,
        duration_ms: Option<u64>,
        timestamp: u64,
    ) -> Result<(), String> {
        // Whole load-or-backfill -> accumulate -> save sequence under the lock
        // (see [`STATS_LOCK`]): concurrent `get` / `record_add` calls can never
        // interleave and drop one accumulation.
        let _guard = STATS_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let mut store = Self::load_or_backfill_all_from(path, raw_items, &[]);
        Self::accumulate(&mut store, text, duration_ms, timestamp);
        Self::save_to(path, &store)
    }

    /// Record one successful AI tool action (translate / polish / explain) + token usage.
    ///
    /// ORDERING: call this BEFORE `ActionHistoryManager::add_with_meta` for the same item
    /// so first-run `backfill_actions_from_history` never double-counts it.
    pub fn record_action(
        kind: ActionHistoryKind,
        source: ActionSource,
        original: &str,
        result: &str,
        usage: crate::llm::LlmUsage,
    ) -> Result<(), String> {
        let _ = result;
        if original.trim().is_empty() {
            return Ok(());
        }
        Self::record_action_at(kind, source, original, usage, now_ms())
    }

    pub(crate) fn record_action_at(
        kind: ActionHistoryKind,
        source: ActionSource,
        original: &str,
        usage: crate::llm::LlmUsage,
        timestamp: u64,
    ) -> Result<(), String> {
        if original.trim().is_empty() {
            return Ok(());
        }
        let path = stats_file();
        let (need_voice, need_actions) = {
            let _guard = STATS_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
            let probe = Self::load_from(&path);
            (
                !probe.backfilled || probe.version < HOURLY_BACKFILL_VERSION,
                !probe.actions.backfilled,
            )
        };
        let raw_items = need_voice.then(HistoryManager::load_raw);
        let raw_action_items = need_actions.then(crate::history::ActionHistoryManager::load_raw);

        let _guard = STATS_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let mut store = Self::load_from(&path);
        let _ = Self::apply_backfills(&mut store, raw_items.as_deref(), raw_action_items.as_deref());
        Self::accumulate_action(&mut store, kind, Some(source), original, usage, timestamp);
        Self::save_to(&path, &store)
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_action_at_in(
        path: &Path,
        raw_items: &[HistoryItem],
        raw_action_items: &[ActionHistoryItem],
        kind: ActionHistoryKind,
        source: ActionSource,
        original: &str,
        usage: crate::llm::LlmUsage,
        timestamp: u64,
    ) -> Result<(), String> {
        let _guard = STATS_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let mut store = Self::load_or_backfill_all_from(path, raw_items, raw_action_items);
        Self::accumulate_action(&mut store, kind, Some(source), original, usage, timestamp);
        Self::save_to(path, &store)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(label: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "voice-key-stats-test-{}-{label}.json",
            uuid::Uuid::new_v4().simple()
        ))
    }

    fn item(id: &str, timestamp: u64, text: &str, duration: Option<u64>) -> HistoryItem {
        HistoryItem {
            id: id.into(),
            timestamp,
            text: text.into(),
            duration,
            source: None,
        }
    }

    fn selection_item(id: &str, timestamp: u64, text: &str) -> HistoryItem {
        HistoryItem {
            id: id.into(),
            timestamp,
            text: text.into(),
            duration: None,
            source: Some("selection".into()),
        }
    }

    #[test]
    fn count_characters_matches_frontend_whitespace_rule() {
        assert_eq!(count_characters("hello world"), 10);
        assert_eq!(count_characters(" 你 好\n\t世界 "), 4);
        assert_eq!(count_characters("   \n\t"), 0);
        // U+0085 (NEL) is Unicode White_Space (stripped); U+FEFF (BOM) is not
        // (counted). JS `/\s/u` classifies both the opposite way — the TS
        // mirror must follow THIS rule on both code points.
        assert_eq!(count_characters("\u{85}a\u{feff}"), 2);
    }

    #[test]
    fn record_add_accumulates_totals_and_daily() {
        let path = temp_path("accumulate");
        // Same timestamp on purpose: both records must land in ONE daily bucket.
        let ts = now_ms();
        StatsManager::record_add_at_in(&path, &[], "你好 world", Some(1500), ts)
            .expect("first record");
        StatsManager::record_add_at_in(&path, &[], "ab c", Some(500), ts).expect("second record");
        let store = StatsManager::load_from(&path);
        let expected_chars = count_characters("你好 world") + count_characters("ab c");
        assert_eq!(store.totals.sessions, 2);
        assert_eq!(store.totals.characters, expected_chars);
        assert_eq!(store.totals.audio_ms, 2000);
        assert_eq!(store.daily.len(), 1);
        let day = store.daily.get(&day_key(ts)).expect("day bucket");
        assert_eq!(day.sessions, 2);
        assert_eq!(day.characters, expected_chars);
        assert_eq!(day.audio_ms, 2000);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn legacy_number_daily_file_keeps_totals() {
        let path = temp_path("legacy-daily");
        // A v1 file: each daily value is a bare character count, not an object.
        // Parsing must upgrade in place, never fall back to `default()` (which
        // would silently reset lifetime totals).
        let legacy = r#"{
            "version": 1,
            "backfilled": true,
            "totals": { "sessions": 3, "characters": 30, "audioMs": 3000 },
            "daily": { "2024-01-01": 12, "2024-01-02": 18 }
        }"#;
        fs::write(&path, legacy).expect("write legacy stats");
        let store = StatsManager::load_from(&path);
        assert_eq!(store.totals.sessions, 3);
        assert_eq!(store.totals.characters, 30);
        assert_eq!(store.totals.audio_ms, 3000);
        let day = store.daily.get("2024-01-01").expect("legacy day kept");
        assert_eq!(day.characters, 12);
        assert_eq!(day.sessions, 0);
        assert_eq!(day.audio_ms, 0);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn backfill_is_idempotent() {
        let items = vec![
            item("1", 1_700_000_000_000, "第一条记录", Some(1000)),
            item("2", 1_600_000_000_000, "second one", None),
        ];
        let mut store = StatsStore::default();
        assert!(StatsManager::backfill_from_history(&mut store, &items));
        assert!(store.backfilled);
        assert_eq!(store.totals.sessions, 2);
        assert_eq!(
            store.totals.characters,
            count_characters("第一条记录") + count_characters("second one")
        );
        assert_eq!(store.totals.audio_ms, 1000);

        // A second backfill must change nothing.
        let snapshot = store.clone();
        assert!(!StatsManager::backfill_from_history(&mut store, &items));
        assert_eq!(store, snapshot);
    }

    #[test]
    fn deleting_history_keeps_lifetime_stats() {
        let path = temp_path("delete-history");
        let items = vec![item("1", 1_700_000_000_000, "keep me", Some(700))];
        // First run: seed from history, then record a live session.
        let seeded = StatsManager::load_or_backfill_from(&path, &items);
        assert!(seeded.backfilled);
        StatsManager::record_add_at_in(&path, &items, "new", Some(100), 1_700_100_000_000)
            .expect("record");
        let before = fs::read_to_string(&path).expect("read stats");

        // Simulate clear/delete history: raw history is now empty. A reload
        // must NOT re-seed or otherwise change the persisted stats.
        let after_clear = StatsManager::load_or_backfill_from(&path, &[]);
        assert_eq!(after_clear.totals.sessions, 2);
        assert_eq!(
            after_clear.totals.characters,
            count_characters("keep me") + count_characters("new")
        );
        assert_eq!(fs::read_to_string(&path).expect("read stats"), before);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn deleting_history_keeps_windowed_stats() {
        let path = temp_path("windowed");
        let ts = now_ms();
        StatsManager::record_add_at_in(&path, &[], "keep me", Some(700), ts).expect("record");
        let before = StatsManager::load_from(&path);
        // Clear history -> reload with no raw items. The per-day window fields
        // (today / last-N-days) must stay byte-identical; only history may
        // shrink, never the persisted stats the frontend reads.
        let after = StatsManager::load_or_backfill_from(&path, &[]);
        assert_eq!(after.daily, before.daily);
        assert_eq!(after.totals, before.totals);
        assert_eq!(
            fs::read_to_string(&path).expect("read stats"),
            serde_json::to_string_pretty(&before).expect("serialize")
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn retention_prune_does_not_touch_stats() {
        let path = temp_path("prune");
        // 400 days old: far beyond HISTORY_RETENTION_DAYS (90). The raw
        // (unpruned) backfill must still count it...
        let old_ts = now_ms().saturating_sub(400 * 24 * 60 * 60 * 1000);
        let items = vec![item("old", old_ts, "pre-retention", Some(900))];
        StatsManager::load_or_backfill_from(&path, &items);
        // ...and once history is pruned down to empty, totals stay put.
        let store = StatsManager::load_or_backfill_from(&path, &[]);
        assert_eq!(store.totals.sessions, 1);
        assert_eq!(store.totals.characters, count_characters("pre-retention"));
        assert_eq!(store.totals.audio_ms, 900);
        assert_eq!(store.daily.len(), 1);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn stats_json_uses_camel_case_keys() {
        let mut store = StatsStore::default();
        StatsManager::accumulate(&mut store, "hi", Some(5), 0);
        let json = serde_json::to_value(&store).expect("serialize");
        assert!(json.get("totals").and_then(|t| t.get("audioMs")).is_some());
        assert!(json.get("totals").and_then(|t| t.get("audio_ms")).is_none());
        assert!(json.get("backfilled").is_some());
        // Per-day values serialize as objects (not bare numbers) with the
        // camelCase `audioMs` key, which the frontend window sums rely on.
        let day = json
            .get("daily")
            .and_then(|d| d.as_object())
            .and_then(|d| d.values().next())
            .expect("daily entry");
        assert!(day.get("sessions").is_some());
        assert!(day.get("characters").is_some());
        assert!(day.get("audioMs").is_some());
        assert!(day.get("audio_ms").is_none());
    }

    #[test]
    fn record_add_accumulates_hourly_bucket() {
        let path = temp_path("hourly-accumulate");
        let ts = now_ms();
        let earlier = ts.saturating_sub(3 * 60 * 60 * 1000); // 3h apart: always a different hour-of-day
        StatsManager::record_add_at_in(&path, &[], "你好 world", Some(1500), earlier)
            .expect("first record");
        StatsManager::record_add_at_in(&path, &[], "ab c", Some(500), ts).expect("second record");
        let store = StatsManager::load_from(&path);
        let early_hour = hour_of(earlier);
        let late_hour = hour_of(ts);
        assert_ne!(early_hour, late_hour);
        assert_eq!(
            store.hourly.get(&early_hour).copied().unwrap_or(0),
            count_characters("你好 world")
        );
        assert_eq!(
            store.hourly.get(&late_hour).copied().unwrap_or(0),
            count_characters("ab c")
        );
        let total: u64 = store.hourly.values().sum();
        assert_eq!(
            total,
            count_characters("你好 world") + count_characters("ab c")
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn stats_v2_file_backfills_hourly_from_history() {
        let path = temp_path("v2-migration");
        // A typical v2 file: backfilled lifetime totals, no `hourly` field.
        let legacy = r#"{
            "version": 2,
            "backfilled": true,
            "totals": { "sessions": 1, "characters": 4, "audioMs": 0 },
            "daily": { "2024-01-01": { "sessions": 1, "characters": 4, "audioMs": 0 } }
        }"#;
        fs::write(&path, legacy).expect("write v2 stats");
        let items = vec![
            item("1", 1_700_000_000_000, "abcd", Some(1000)),
            item("2", 1_700_000_000_000 - 3 * 60 * 60 * 1000, "ef", None),
        ];
        let store = StatsManager::load_or_backfill_from(&path, &items);
        assert_eq!(store.version, STATS_VERSION);
        let early_hour = hour_of(items[1].timestamp);
        let late_hour = hour_of(items[0].timestamp);
        assert_ne!(early_hour, late_hour);
        assert_eq!(store.hourly.get(&late_hour).copied().unwrap_or(0), 4);
        assert_eq!(store.hourly.get(&early_hour).copied().unwrap_or(0), 2);
        // Migration must not touch the lifetime totals.
        assert_eq!(store.totals.sessions, 1);
        assert_eq!(store.totals.characters, 4);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn v2_not_backfilled_does_not_double_count_hourly() {
        let path = temp_path("v2-not-backfilled");
        // v2 but the one-shot totals backfill never ran (hourly starts empty,
        // then `backfill_from_history` folds it through `accumulate`). The
        // hourly migration must CLEAR and re-fold, never add on top.
        let legacy = r#"{
            "version": 2,
            "backfilled": false,
            "totals": { "sessions": 0, "characters": 0, "audioMs": 0 },
            "daily": {}
        }"#;
        fs::write(&path, legacy).expect("write v2 stats");
        let items = vec![item("1", 1_700_000_000_000, "abcd", Some(1000))];
        let store = StatsManager::load_or_backfill_from(&path, &items);
        let hour = hour_of(items[0].timestamp);
        assert_eq!(store.hourly.get(&hour).copied().unwrap_or(0), 4);
        let total: u64 = store.hourly.values().sum();
        assert_eq!(total, 4);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn hourly_backfill_is_idempotent() {
        let path = temp_path("hourly-idempotent");
        let legacy = r#"{
            "version": 2,
            "backfilled": true,
            "totals": { "sessions": 1, "characters": 4, "audioMs": 0 },
            "daily": { "2024-01-01": { "sessions": 1, "characters": 4, "audioMs": 0 } }
        }"#;
        fs::write(&path, legacy).expect("write v2 stats");
        let items = vec![item("1", 1_700_000_000_000, "abcd", Some(1000))];
        let migrated = StatsManager::load_or_backfill_from(&path, &items);
        assert_eq!(migrated.version, STATS_VERSION);
        let snapshot = fs::read_to_string(&path).expect("read stats");

        // Same items again: version is current, nothing may change.
        let again = StatsManager::load_or_backfill_from(&path, &items);
        assert_eq!(again.hourly, migrated.hourly);
        assert_eq!(fs::read_to_string(&path).expect("read stats"), snapshot);

        // Later history deletion/pruning must NOT rebuild (and wipe) the
        // buckets: the migration is one-shot by version, not per load.
        let after_clear = StatsManager::load_or_backfill_from(&path, &[]);
        assert_eq!(after_clear.hourly, migrated.hourly);
        assert_eq!(fs::read_to_string(&path).expect("read stats"), snapshot);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn backfill_skips_selection_originals() {
        // 选区动作原文（source: "selection"）只入史供回溯，从不走 record_add；
        // 总量与小时桶回填都必须跳过，否则迁移把非听写字符算进「识别字符」。
        let items = vec![
            item("1", 1_700_000_000_000, "dictated", Some(100)),
            selection_item("2", 1_700_000_000_000, "被替换的选区原文"),
        ];
        let mut store = StatsStore::default();
        assert!(StatsManager::backfill_from_history(&mut store, &items));
        assert_eq!(store.totals.sessions, 1);
        assert_eq!(store.totals.characters, count_characters("dictated"));
        let total: u64 = store.hourly.values().sum();
        assert_eq!(total, count_characters("dictated"));

        // 小时桶迁移同样过滤（v2 文件路径）。
        let mut v2 = StatsStore {
            version: 2,
            backfilled: true,
            ..StatsStore::default()
        };
        assert!(StatsManager::backfill_hourly(&mut v2, &items));
        let total: u64 = v2.hourly.values().sum();
        assert_eq!(total, count_characters("dictated"));
    }

    #[test]
    fn missing_version_field_triggers_hourly_migration() {
        let path = temp_path("missing-version");
        // 字段级 serde default = 0：缺 version 的文件必须走 v2 迁移路径，
        // 而不是被容器 default 盖成当前版本永远跳过。
        let legacy = r#"{
            "backfilled": true,
            "totals": { "sessions": 1, "characters": 4, "audioMs": 0 },
            "daily": { "2024-01-01": { "sessions": 1, "characters": 4, "audioMs": 0 } }
        }"#;
        fs::write(&path, legacy).expect("write versionless stats");
        let items = vec![item("1", 1_700_000_000_000, "abcd", Some(1000))];
        let store = StatsManager::load_or_backfill_from(&path, &items);
        assert_eq!(store.version, STATS_VERSION);
        let hour = hour_of(items[0].timestamp);
        assert_eq!(store.hourly.get(&hour).copied().unwrap_or(0), 4);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn record_action_tracks_hub_and_all_sources_independently_of_voice_stats() {
        let path = temp_path("action-stats");
        let ts = now_ms();
        let usage1 = crate::llm::LlmUsage {
            prompt_tokens: 80,
            completion_tokens: 40,
            total_tokens: 120,
            estimated: false,
        };
        let usage2 = crate::llm::LlmUsage {
            prompt_tokens: 50,
            completion_tokens: 30,
            total_tokens: 80,
            estimated: true,
        };

        // Hub 翻译
        StatsManager::record_action_at_in(
            &path,
            &[],
            &[],
            ActionHistoryKind::Translate,
            ActionSource::Hub,
            "hello world",
            usage1,
            ts,
        )
        .expect("record hub translate");

        // Hub 润色
        StatsManager::record_action_at_in(
            &path,
            &[],
            &[],
            ActionHistoryKind::Polish,
            ActionSource::Hub,
            "今天天气很好",
            usage2,
            ts,
        )
        .expect("record hub polish");

        // 语音听写润色（计入润色总次数与总 Token，但不计入 Hub Token）
        StatsManager::record_action_at_in(
            &path,
            &[],
            &[],
            ActionHistoryKind::Polish,
            ActionSource::Dictation,
            "语音口述内容",
            usage1,
            ts,
        )
        .expect("record dictation polish");

        // Hub 解释说明
        StatsManager::record_action_at_in(
            &path,
            &[],
            &[],
            ActionHistoryKind::Explain,
            ActionSource::Hub,
            "async await",
            usage1,
            ts,
        )
        .expect("record hub explain");

        let store = StatsManager::load_from(&path);
        assert_eq!(store.version, STATS_VERSION);
        // 语音听写统计完全不受影响
        assert_eq!(store.totals.sessions, 0);
        assert_eq!(store.totals.characters, 0);
        // 翻译：1次（Hub 1次，120 tokens，Hub 120 tokens）
        assert_eq!(store.actions.translate.calls, 1);
        assert_eq!(store.actions.translate.hub_calls, 1);
        assert_eq!(store.actions.translate.total_tokens, 120);
        assert_eq!(store.actions.translate.hub_tokens, 120);
        // 润色：2次（Hub 1次 + 语音听写1次，总 200 tokens，Hub 80 tokens，估算1次）
        assert_eq!(store.actions.polish.calls, 2);
        assert_eq!(store.actions.polish.hub_calls, 1);
        assert_eq!(store.actions.polish.total_tokens, 200);
        assert_eq!(store.actions.polish.hub_tokens, 80);
        assert_eq!(store.actions.polish.estimated_calls, 1);
        // 解释说明：1次（Hub 1次，120 tokens，Hub 120 tokens）
        assert_eq!(store.actions.explain.calls, 1);
        assert_eq!(store.actions.explain.hub_calls, 1);
        assert_eq!(store.actions.explain.total_tokens, 120);
        assert_eq!(store.actions.explain.hub_tokens, 120);
        // 按日与小时桶汇总正确
        let day = store.actions.daily.get(&day_key(ts)).expect("action day");
        assert_eq!(day.translate_calls, 1);
        assert_eq!(day.polish_calls, 2);
        assert_eq!(day.explain_calls, 1);
        assert_eq!(day.hub_calls, 3);
        assert_eq!(day.hub_tokens, 320);
        assert_eq!(day.total_tokens, 440);
        assert_eq!(store.actions.hourly_calls.get(&hour_of(ts)), Some(&4));

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn backfill_actions_from_history_is_idempotent_and_survives_deletion() {
        let path = temp_path("action-backfill");
        let ts = now_ms();
        let existing_actions = vec![
            ActionHistoryItem {
                id: "a1".into(),
                kind: ActionHistoryKind::Translate,
                timestamp: ts,
                original: "hello".into(),
                result: "你好".into(),
                target_language: Some("chinese".into()),
                source: Some(ActionSource::Hub),
                usage: Some(crate::history::ActionTokenUsage {
                    prompt_tokens: 30,
                    completion_tokens: 20,
                    total_tokens: 50,
                    estimated: false,
                }),
            },
            ActionHistoryItem {
                id: "a2".into(),
                kind: ActionHistoryKind::Explain,
                timestamp: ts,
                original: "Mutex".into(),
                result: "互斥锁".into(),
                target_language: None,
                source: Some(ActionSource::Hub),
                usage: None,
            },
        ];

        let seeded = StatsManager::load_or_backfill_all_from(&path, &[], &existing_actions);
        assert!(seeded.actions.backfilled);
        assert_eq!(seeded.actions.translate.calls, 1);
        assert_eq!(seeded.actions.translate.hub_calls, 1);
        assert_eq!(seeded.actions.translate.hub_tokens, 50);
        assert_eq!(seeded.actions.explain.calls, 1);
        assert_eq!(seeded.actions.explain.hub_calls, 1);

        // 清空动作历史后再次加载：统计保持不变，不缩水、不重复回填
        let after_clear = StatsManager::load_or_backfill_all_from(&path, &[], &[]);
        assert_eq!(after_clear.actions, seeded.actions);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn v3_to_v4_upgrade_preserves_existing_hourly_buckets() {
        let path = temp_path("v3-to-v4-preserve-hourly");
        // Existing v3 user: hourly already recorded 500 chars at hour 14,
        // and history was later cleared/pruned so raw_items is empty.
        let legacy = r#"{
            "version": 3,
            "backfilled": true,
            "totals": { "sessions": 10, "characters": 500, "audioMs": 12000 },
            "daily": { "2026-01-01": { "sessions": 10, "characters": 500, "audioMs": 12000 } },
            "hourly": { "14": 500 }
        }"#;
        fs::write(&path, legacy).expect("write v3 stats");
        let action_items = vec![ActionHistoryItem {
            id: "a1".into(),
            kind: ActionHistoryKind::Translate,
            timestamp: now_ms(),
            original: "hello".into(),
            result: "你好".into(),
            target_language: Some("chinese".into()),
            source: Some(ActionSource::Hub),
            usage: None,
        }];

        let upgraded = StatsManager::load_or_backfill_all_from(&path, &[], &action_items);
        assert_eq!(upgraded.version, STATS_VERSION);
        // v3 hourly MUST NOT be wiped when upgrading to v4!
        assert_eq!(upgraded.hourly.get(&14), Some(&500));
        // Actions backfill still runs once on v3 -> v4 upgrade.
        assert!(upgraded.actions.backfilled);
        assert_eq!(upgraded.actions.translate.calls, 1);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn corrupted_stats_file_is_backed_up_to_bak() {
        let path = temp_path("corrupt-bak");
        fs::write(&path, "{not valid json").expect("write corrupt");
        let store = StatsManager::load_from(&path);
        assert_eq!(store.totals.sessions, 0);
        let bak = path.with_extension("json.bak");
        assert_eq!(fs::read_to_string(&bak).unwrap(), "{not valid json");
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&bak);
    }
}
