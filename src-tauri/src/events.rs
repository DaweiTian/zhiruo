//! Window-targeted event routing (0.15 audit MEDIUM).
//!
//! `app.emit` broadcasts to every window: transcripts, recent-clipboard
//! entries and selection previews ended up in windows that never display
//! them (HUD, background recorder, ...). Every event now goes through exactly
//! one fan-out helper here, so the target set lives in a single place and a
//! call site cannot misroute an event. Listener map (verified against
//! `src/lib/tauri-api.ts` consumers):
//!
//! - `overlay-update` / `audio-level` → overlay + session (HUD & SessionHUD)
//! - `transcription` / `error` → main (toasts + page refreshes)
//! - `inject-fallback` → overlay (HUD soft hint)
//! - `capsule-hint` → overlay (HUD soft hint, arbitrary text)
//! - `hint` → main (non-error guidance toast)
//! - `picker-update` / `picker-closing` → picker (data push + fade-out trigger)
//! - `hub-update` → hub (contains selection preview + LLM results)
//! - `result-update` → result（后台处理胶囊与翻译/润色/解释结果卡片）
//! - `action-history-updated` → main（AI 动作历史写入后通知对应历史页实时刷新）
//! - `start-recording` / `stop-recording` / `streaming-final` → background
//! - `config-updated` → background + main（脱敏配置，录音窗麦克风热更新 + 主窗历史保留天数同步）
//! - `app-language-changed` stays a broadcast: every window retranslates
//!   (`main.tsx`) and the payload is only a language snapshot.

use crate::windowing::{
    BACKGROUND_WINDOW_LABEL, HUB_WINDOW_LABEL, MAIN_WINDOW_LABEL, OVERLAY_WINDOW_LABEL,
    PICKER_WINDOW_LABEL, RESULT_WINDOW_LABEL, SESSION_WINDOW_LABEL,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Runtime};

fn to_all<R: Runtime, S: Serialize>(
    app: &AppHandle<R>,
    targets: &[&str],
    event: &str,
    payload: &S,
) {
    for target in targets {
        let _ = app.emit_to(*target, event, payload);
    }
}

/// 会话胶囊内容（状态 / 流式转写增量 / 成功转写）：待机胶囊 + 会话胶囊。
pub(crate) fn overlay_update<R: Runtime>(app: &AppHandle<R>, payload: &serde_json::Value) {
    to_all(
        app,
        &[OVERLAY_WINDOW_LABEL, SESSION_WINDOW_LABEL],
        "overlay-update",
        payload,
    );
}

/// 完整转写结果：主窗口（toast + 首页 / 历史刷新）。
pub(crate) fn transcription<R: Runtime>(app: &AppHandle<R>, text: &str) {
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "transcription", text);
}

/// 会话错误（消息可能含 LLM / ASR 错误细节）：主窗口 toast。
pub(crate) fn session_error<R: Runtime>(app: &AppHandle<R>, message: &serde_json::Value) {
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "error", message);
}

/// 录音电平：会话胶囊波形 + 待机胶囊 latch 静音判定。
pub(crate) fn audio_level<R: Runtime>(app: &AppHandle<R>, level: f32) {
    to_all(
        app,
        &[OVERLAY_WINDOW_LABEL, SESSION_WINDOW_LABEL],
        "audio-level",
        &level,
    );
}

/// 注入兼容回退软提示：待机胶囊。
pub(crate) fn inject_fallback<R: Runtime>(app: &AppHandle<R>, reason: &serde_json::Value) {
    let _ = app.emit_to(OVERLAY_WINDOW_LABEL, "inject-fallback", reason);
}

/// 胶囊旁软提示（任意文案）：缺 API Key / 热键回退这类「用户必须看见」的
/// 配置问题。只发待机胶囊——会话未开始时 session 窗不可见，这是唯一常驻面。
pub(crate) fn capsule_hint<R: Runtime>(app: &AppHandle<R>, message: &serde_json::Value) {
    let _ = app.emit_to(OVERLAY_WINDOW_LABEL, "capsule-hint", message);
}

/// 引导性提示（非错误）：主窗 toast（如「请在其他应用中按住说话」）。
pub(crate) fn hint<R: Runtime>(app: &AppHandle<R>, message: &serde_json::Value) {
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "hint", message);
}

/// 胶囊轻闪（无状态变更）：处理中被再次触发 PTT 时给一次「听见了、但没动」
/// 的视觉反馈，避免被当成热键失灵。不携带状态，渲染层只重播徽章弹动。
pub(crate) fn capsule_nudge<R: Runtime>(app: &AppHandle<R>) {
    to_all(
        app,
        &[OVERLAY_WINDOW_LABEL, SESSION_WINDOW_LABEL],
        "capsule-nudge",
        &(),
    );
}

/// 速插面板数据（含最近剪贴板全文）：仅 picker。
pub(crate) fn picker_update<R: Runtime>(app: &AppHandle<R>, payload: &serde_json::Value) {
    let _ = app.emit_to(PICKER_WINDOW_LABEL, "picker-update", payload);
}

/// 速插面板柔和淡出通知（带关闭代际）：仅 picker。
pub(crate) fn picker_closing<R: Runtime>(app: &AppHandle<R>, gen: u64) {
    let _ = app.emit_to(PICKER_WINDOW_LABEL, "picker-closing", serde_json::json!({ "gen": gen }));
}

/// 选区 hub 数据（含选区预览与 LLM 结果）：仅 hub。
pub(crate) fn hub_update<R: Runtime>(app: &AppHandle<R>, payload: &serde_json::Value) {
    let _ = app.emit_to(HUB_WINDOW_LABEL, "hub-update", payload);
}

/// 选区结果浮窗数据（后台处理胶囊与翻译/润色/解释结果卡片）：仅 result。
pub(crate) fn result_update<R: Runtime>(app: &AppHandle<R>, payload: &serde_json::Value) {
    let _ = app.emit_to(RESULT_WINDOW_LABEL, "result-update", payload);
}

/// 录音器控制（start / stop / 流式收尾标记）：仅 background。
pub(crate) fn recorder_event<R: Runtime, S: Serialize>(
    app: &AppHandle<R>,
    event: &str,
    payload: &S,
) {
    let _ = app.emit_to(BACKGROUND_WINDOW_LABEL, event, payload);
}

/// 配置快照（已脱敏）：录音窗（麦克风设备热更新）与主窗（历史保留天数等即时同步）。
pub(crate) fn config_updated<R: Runtime, S: Serialize>(app: &AppHandle<R>, payload: &S) {
    to_all(
        app,
        &[BACKGROUND_WINDOW_LABEL, MAIN_WINDOW_LABEL],
        "config-updated",
        payload,
    );
}

/// 语音历史变更通知（设置修改保留天数触发裁剪后通知主窗实时刷新语音识别历史页）。
pub(crate) fn history_updated<R: Runtime>(app: &AppHandle<R>) {
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "history-updated", &());
}

/// AI 动作历史更新通知（翻译 / 润色 / 解释说明写入新记录或按保留天数裁剪后通知主窗对应历史页实时刷新）。
pub(crate) fn action_history_updated<R: Runtime>(app: &AppHandle<R>, kind: &str) {
    let _ = app.emit_to(
        MAIN_WINDOW_LABEL,
        "action-history-updated",
        serde_json::json!({ "kind": kind }),
    );
}

/// 全部 AI 动作历史均可能受影响（如修改统一保留天数触发全局裁剪）。
pub(crate) fn all_action_histories_updated<R: Runtime>(app: &AppHandle<R>) {
    for kind in ["translate", "polish", "explain"] {
        action_history_updated(app, kind);
    }
}

/// 统计存储更新通知（语音听写或 AI 工具动作写入后通知主窗首页实时刷新统计与趋势图）。
pub(crate) fn stats_updated<R: Runtime>(app: &AppHandle<R>) {
    let _ = app.emit_to(MAIN_WINDOW_LABEL, "stats-updated", &());
}
