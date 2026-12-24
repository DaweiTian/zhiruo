import { LLM_REFINE, TRANSLATION } from '@/shared/constants'
import { DEFAULT_CLOUD_DIALECT, DEFAULT_CLOUD_PRESET } from '@/shared/cloud-asr'
import { normalizeHistoryConfig } from '@/lib/history-utils'
import {
  normalizeLLMRefineConfig,
  resolveLLMConnection,
  normalizeUserGlossary,
  MAX_SNIPPET_LENGTH,
} from '@/shared/llm-config'
import type {
  AppConfig,
  AsrLanguage,
  InjectConfig,
  InjectMode,
  LLMRefineConfig,
  PickerConfig,
  PickerFocusAction,
} from '@/shared/types'

const LLM_CONNECTION_KEYS = [
  'openai',
  'deepseek',
  'openrouter',
  'tokendance',
  'mimo',
  'custom',
] as const

export type RefineFeatureFlags = {
  enabled: boolean
  translateOutput: boolean
  translationEnabled: boolean
}

export type MicrophoneDeviceIdentity = {
  deviceId: string
  label: string
}

function normalizeMicrophoneLabel(label: string): string {
  return label.trim().replace(/\s+/g, ' ').toLowerCase()
}

/**
 * A Chromium media-device ID can change when its origin/salt or the OS audio endpoint changes.
 * Rebind only when the stored ID is gone and one current device has the same exposed label.
 * Duplicate labels intentionally require an explicit user choice.
 */
export function resolveMicrophoneDeviceMigration(
  selectedDeviceId: string,
  selectedDeviceLabel: string,
  devices: MicrophoneDeviceIdentity[],
): MicrophoneDeviceIdentity | null {
  const normalizedDeviceId = selectedDeviceId.trim()
  const normalizedLabel = normalizeMicrophoneLabel(selectedDeviceLabel)
  if (!normalizedDeviceId || !normalizedLabel) return null
  if (devices.some((device) => device.deviceId === normalizedDeviceId)) return null

  const labelMatches = devices.filter(
    (device) => device.deviceId && normalizeMicrophoneLabel(device.label) === normalizedLabel,
  )
  return labelMatches.length === 1 ? labelMatches[0] : null
}

export function isRefineConfigComplete(config: LLMRefineConfig): boolean {
  const connection = resolveLLMConnection(config)
  return Boolean(connection.endpoint.trim() && connection.model.trim() && connection.apiKey.trim())
}

/** Maps a connection fingerprint to the timestamp of its last successful test. */
export type RefineConnectionValidationCache = Map<string, number>

/**
 * Stable identity of the resolved connection. Never log or persist this value: it
 * embeds the renderer-visible API key so that editing any connection field naturally
 * misses the cache and triggers a fresh test.
 */
export function getRefineConnectionFingerprint(config: LLMRefineConfig): string {
  const connection = resolveLLMConnection(config)
  return [connection.provider, connection.endpoint, connection.model, connection.apiKey].join('\n')
}

export function isRefineConnectionCacheFresh(
  cache: RefineConnectionValidationCache,
  fingerprint: string,
  now: number,
): boolean {
  const validatedAt = cache.get(fingerprint)
  if (validatedAt === undefined) return false
  if (now - validatedAt > LLM_REFINE.CONNECTION_CACHE_TTL_MS) {
    cache.delete(fingerprint)
    return false
  }
  return true
}

export function markRefineConnectionValidated(
  cache: RefineConnectionValidationCache,
  fingerprint: string,
  now: number,
): void {
  cache.set(fingerprint, now)
}

export function invalidateRefineConnection(
  cache: RefineConnectionValidationCache,
  fingerprint: string,
): void {
  cache.delete(fingerprint)
}

export function readRefineFeatureFlags(config: AppConfig): RefineFeatureFlags {
  const refine = normalizeLLMRefineConfig(config.llmRefine)
  return {
    enabled: refine.enabled,
    translateOutput: refine.translateOutput,
    translationEnabled: config.translation.enabled,
  }
}

export function anyRefineFeatureOn(flags: RefineFeatureFlags): boolean {
  return flags.enabled || flags.translateOutput || flags.translationEnabled
}

export function applyRefineFeatureFlags(
  config: AppConfig,
  refine: LLMRefineConfig,
  flags: RefineFeatureFlags,
): AppConfig {
  return {
    ...config,
    llmRefine: normalizeLLMRefineConfig({
      ...refine,
      enabled: flags.enabled,
      translateOutput: flags.translateOutput,
    }),
    translation: {
      ...config.translation,
      enabled: flags.translationEnabled,
    },
  }
}

export type ReconcileRefineFeaturesResult = {
  config: AppConfig
  /** Snapshot that should remain in the settings-page ref after this reconcile. */
  snapshot: RefineFeatureFlags | null
  /** True when restored/kept features are on and the new connection should be re-checked. */
  shouldReverifyConnection: boolean
}

/**
 * After a connection-affecting change (provider switch, etc.):
 * - complete target: restore snapshot if present, otherwise keep current feature flags
 * - incomplete target: force features off; snapshot prior flags once so a later complete
 *   target can restore the user's intent
 */
export function reconcileRefineFeaturesAfterConnectionChange(
  prev: AppConfig,
  nextRefine: LLMRefineConfig,
  snapshot: RefineFeatureFlags | null,
): ReconcileRefineFeaturesResult {
  const normalizedNext = normalizeLLMRefineConfig(nextRefine)
  const currentFlags = readRefineFeatureFlags(prev)

  if (isRefineConfigComplete(normalizedNext)) {
    const restoredFlags = snapshot ?? currentFlags
    return {
      config: applyRefineFeatureFlags(prev, normalizedNext, restoredFlags),
      snapshot: null,
      shouldReverifyConnection: anyRefineFeatureOn(restoredFlags),
    }
  }

  const nextSnapshot = snapshot ?? (anyRefineFeatureOn(currentFlags) ? currentFlags : null)

  return {
    config: applyRefineFeatureFlags(prev, normalizedNext, {
      enabled: false,
      translateOutput: false,
      translationEnabled: false,
    }),
    snapshot: nextSnapshot,
    shouldReverifyConnection: false,
  }
}

export function normalizeRendererConfig(loadedConfig: AppConfig): AppConfig {
  return {
    ...loadedConfig,
    asr: {
      ...loadedConfig.asr,
      lowVolumeMode: loadedConfig.asr?.lowVolumeMode ?? true,
      micKeepAlive: loadedConfig.asr?.micKeepAlive ?? true,
      microphoneDeviceId: loadedConfig.asr?.microphoneDeviceId ?? '',
      microphoneDeviceLabel: loadedConfig.asr?.microphoneDeviceLabel ?? '',
      cloudPreset: loadedConfig.asr?.cloudPreset || DEFAULT_CLOUD_PRESET,
      cloudDialect: loadedConfig.asr?.cloudDialect || DEFAULT_CLOUD_DIALECT,
      // 热词表清洗与 `llmRefine.userGlossary` 同一纪律（trim / 去重 / 100 条 × 64 字）。
      hotwords: normalizeUserGlossary(loadedConfig.asr?.hotwords ?? []),
      // 识别语种：非法值退回 `auto`（与 Rust `normalize_asr_language` 同一口径）。
      language: normalizeAsrLanguage(loadedConfig.asr?.language),
    },
    llmRefine: normalizeLLMRefineConfig(loadedConfig.llmRefine),
    translation: {
      enabled: loadedConfig.translation?.enabled ?? TRANSLATION.ENABLED,
      targetLanguage: loadedConfig.translation?.targetLanguage || TRANSLATION.TARGET_LANGUAGE,
    },
    mouse: {
      middleClickPtt: loadedConfig.mouse?.middleClickPtt ?? false,
    },
    picker: normalizePickerConfig(loadedConfig.picker),
    inject: normalizeInjectConfig(loadedConfig.inject),
    history: normalizeHistoryConfig(loadedConfig.history),
  }
}

const PICKER_FOCUS_ACTIONS: readonly PickerFocusAction[] = ['snippets', 'clipboard', 'both', 'hub']
const INJECT_MODES: readonly InjectMode[] = ['auto', 'paste', 'type', 'clipboard']

/** 识别语种归一：非法值退回 `auto`（与 Rust `normalize_asr_language` 同一口径）。 */
export function normalizeAsrLanguage(raw?: string): AsrLanguage {
  const value = (raw ?? '').trim().toLowerCase()
  if (value === 'zh' || value === 'zh-cn' || value === 'zh_cn' || value === 'chinese') return 'zh'
  if (value === 'en' || value === 'en-us' || value === 'en_us' || value === 'english') return 'en'
  return 'auto'
}

/** ASR 段脏检查：决定防抖自动保存是否触发（含 `asr.language`）。 */
export function isAsrConfigDirty(current: AppConfig['asr'], original: AppConfig['asr']): boolean {
  return (
    (current.lowVolumeMode ?? true) !== (original.lowVolumeMode ?? true) ||
    (current.micKeepAlive ?? true) !== (original.micKeepAlive ?? true) ||
    (current.microphoneDeviceId ?? '') !== (original.microphoneDeviceId ?? '') ||
    (current.microphoneDeviceLabel ?? '') !== (original.microphoneDeviceLabel ?? '') ||
    (current.cloudPreset ?? 'mimo') !== (original.cloudPreset ?? 'mimo') ||
    (current.cloudDialect ?? 'chat_asr_data_url') !==
      (original.cloudDialect ?? 'chat_asr_data_url') ||
    (current.cloudEndpoint ?? '') !== (original.cloudEndpoint ?? '') ||
    (current.cloudModel ?? '') !== (original.cloudModel ?? '') ||
    // A stored key is masked as the placeholder in both snapshots, so equal placeholders mean the
    // key was left untouched; any other difference (including clearing or a new key) is a change.
    (current.cloudApiKey ?? '') !== (original.cloudApiKey ?? '') ||
    (current.language ?? 'auto') !== (original.language ?? 'auto') ||
    JSON.stringify(current.hotwords ?? []) !== JSON.stringify(original.hotwords ?? [])
  )
}

/** 注入模式归一：非法值退回 `auto`（与 Rust `normalize_inject_mode` 同一口径）。 */
export function normalizeInjectConfig(raw?: Partial<InjectConfig>): InjectConfig {
  return {
    mode: INJECT_MODES.find((mode) => mode === raw?.mode) ?? 'auto',
    // 缺省 / 非法值按开处理（与 Rust `default_stream_typing` 同一口径）。
    streamTyping: typeof raw?.streamTyping === 'boolean' ? raw.streamTyping : true,
  }
}

export const MAX_CLIPBOARD_KEYWORD_LENGTH = 64

function stripControlChars(value: string): string {
  let out = ''
  for (const ch of value) {
    const code = ch.charCodeAt(0)
    if (code < 0x20 || (code >= 0x7f && code <= 0x9f)) continue
    out += ch
  }
  return out
}

/** 与 Rust `config::normalize_clipboard_custom_keywords` 同口径：剥控制字符、trim、按小写去重，上限 100 条 × 64 字符。 */
export function normalizeClipboardCustomKeywords(raw?: unknown): string[] {
  if (!Array.isArray(raw)) return []
  const seenLower = new Set<string>()
  const result: string[] = []
  for (const item of raw) {
    if (typeof item !== 'string') continue
    const cleaned = stripControlChars(item).trim()
    if (!cleaned || cleaned.length > MAX_CLIPBOARD_KEYWORD_LENGTH) continue
    const lower = cleaned.toLowerCase()
    if (seenLower.has(lower)) continue
    seenLower.add(lower)
    result.push(cleaned)
    if (result.length >= 100) break
  }
  return result
}

export function normalizeClipboardClearSystemSeconds(raw: unknown): number {
  if (typeof raw !== 'number' || !Number.isFinite(raw) || !Number.isInteger(raw)) {
    return 30
  }
  if (raw === 0) {
    return 0
  }
  if (raw >= 5 && raw <= 300) {
    return raw
  }
  return 30
}

export function normalizeClipboardTtlMinutes(raw: unknown): number {
  if (typeof raw !== 'number' || !Number.isFinite(raw) || !Number.isInteger(raw)) {
    return 0
  }
  if (raw === 0) {
    return 0
  }
  if (raw >= 1 && raw <= 10080) {
    return raw
  }
  return 0
}

/**
 * 快速插入面板配置归一：非法落点退回默认，条数上限夹取 5–100，
 * 敏感词清洗与 Rust 同口径（剥控制字符 / trim / 按小写去重 / 100 条 × 64 字符），
 * 系统剪贴板清空秒数与历史过期分钟数按 Rust 同口径校验（整数），
 * 面板宽度夹取 240–720（默认 320，与 Rust `clamp_panel_width` 同口径），
 * 常用词清洗与 `llmRefine.userGlossary` 同一纪律（trim / 去重 / 100 条），
 * 单条上限 256（`MAX_SNIPPET_LENGTH`）。0.10.x 的 `hubButton` 由 Rust 侧
 * 迁移进落点 `hub`，这里不再归一该字段。
 */
export function normalizePickerConfig(raw?: Partial<PickerConfig>): PickerConfig {
  const pickAction = (value: unknown, fallback: PickerFocusAction): PickerFocusAction =>
    PICKER_FOCUS_ACTIONS.find((action) => action === value) ?? fallback
  const limit =
    typeof raw?.clipboardLimit === 'number' && Number.isFinite(raw.clipboardLimit)
      ? Math.min(100, Math.max(5, Math.round(raw.clipboardLimit)))
      : 30
  const panelWidth =
    typeof raw?.panelWidth === 'number' && Number.isFinite(raw.panelWidth)
      ? Math.min(720, Math.max(240, Math.round(raw.panelWidth)))
      : 320
  return {
    enabled: raw?.enabled ?? true,
    x1Action: pickAction(raw?.x1Action, 'snippets'),
    x2Action: pickAction(raw?.x2Action, 'clipboard'),
    clipboardEnabled: raw?.clipboardEnabled ?? true,
    clipboardLimit: limit,
    clipboardFilterSensitive: raw?.clipboardFilterSensitive ?? true,
    clipboardCustomKeywords: normalizeClipboardCustomKeywords(raw?.clipboardCustomKeywords),
    clipboardClearSystemSeconds: normalizeClipboardClearSystemSeconds(
      raw?.clipboardClearSystemSeconds,
    ),
    clipboardTtlMinutes: normalizeClipboardTtlMinutes(raw?.clipboardTtlMinutes),
    learnSnippets: raw?.learnSnippets ?? true,
    userSnippets: normalizeUserGlossary(raw?.userSnippets, MAX_SNIPPET_LENGTH),
    panelWidth,
  }
}

/**
 * Apply only the persisted secret placeholders after an autosave. Values edited again while the
 * IPC request was in flight are left untouched, so refreshing the masked state cannot lose input.
 */
export function applyPersistedSecretState(
  currentConfig: AppConfig,
  savedPatch: Partial<AppConfig>,
  persistedConfig: AppConfig,
): AppConfig {
  let llmRefine = normalizeLLMRefineConfig(currentConfig.llmRefine)
  if (savedPatch.llmRefine) {
    const savedLLMRefine = normalizeLLMRefineConfig(savedPatch.llmRefine)
    const persistedLLMRefine = normalizeLLMRefineConfig(persistedConfig.llmRefine)
    const nextLLMRefine = {
      ...llmRefine,
      openai: { ...llmRefine.openai },
      deepseek: { ...llmRefine.deepseek },
      openrouter: { ...llmRefine.openrouter },
      tokendance: { ...llmRefine.tokendance },
      mimo: { ...llmRefine.mimo },
      custom: { ...llmRefine.custom },
    }

    for (const provider of LLM_CONNECTION_KEYS) {
      if (nextLLMRefine[provider].apiKey === savedLLMRefine[provider].apiKey) {
        nextLLMRefine[provider].apiKey = persistedLLMRefine[provider].apiKey
      }
    }
    llmRefine = normalizeLLMRefineConfig(nextLLMRefine)
  }

  // Mirror the masked state of the cloud ASR key only when the renderer value still matches what
  // was sent, so edits made while the save was in flight are never overwritten.
  let asr = currentConfig.asr
  if (savedPatch.asr) {
    const savedCloudApiKey = savedPatch.asr.cloudApiKey ?? ''
    if ((currentConfig.asr?.cloudApiKey ?? '') === savedCloudApiKey) {
      asr = { ...currentConfig.asr, cloudApiKey: persistedConfig.asr?.cloudApiKey ?? '' }
    }
  }

  return {
    ...currentConfig,
    llmRefine,
    asr,
  }
}

/**
 * Sync the renderer hotkey state with what the main process actually persisted. When
 * `set_config` rolled the accelerators back (`hotkeyRolledBack`, rebind failure) the
 * persisted values replace the rejected ones so `isHotkeyConfigDirty` clears and the
 * invalid value is never re-sent on later autosaves (which would re-trigger the error
 * toast every time). Outside a rollback, persisted values only replace fields the
 * editor still holds from this save, so edits made while the request was in flight are
 * never overwritten.
 */
export function applyPersistedHotkeyState(
  currentConfig: AppConfig,
  savedPatch: Partial<AppConfig>,
  persistedConfig: AppConfig,
  hotkeyRolledBack: boolean,
): AppConfig {
  const savedHotkey = savedPatch.hotkey
  if (!savedHotkey && !hotkeyRolledBack) return currentConfig

  // Rollback without a hotkey patch (defensive): the persisted state wins outright.
  const replaceAll = hotkeyRolledBack && !savedHotkey
  const shouldReplace = (current: string, saved: string | undefined): boolean =>
    replaceAll || (saved !== undefined && current === saved)

  return {
    ...currentConfig,
    hotkey: {
      pttKey: shouldReplace(currentConfig.hotkey.pttKey, savedHotkey?.pttKey)
        ? persistedConfig.hotkey.pttKey
        : currentConfig.hotkey.pttKey,
      toggleSettings: shouldReplace(
        currentConfig.hotkey.toggleSettings,
        savedHotkey?.toggleSettings,
      )
        ? persistedConfig.hotkey.toggleSettings
        : currentConfig.hotkey.toggleSettings,
      translateKey: shouldReplace(currentConfig.hotkey.translateKey, savedHotkey?.translateKey)
        ? persistedConfig.hotkey.translateKey
        : currentConfig.hotkey.translateKey,
    },
  }
}
