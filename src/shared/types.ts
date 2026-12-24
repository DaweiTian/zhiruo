import type { AppLanguage, LanguageSetting } from './i18n'

export interface VoiceSession {
  id: string
  startTime: Date
  status: 'recording' | 'processing' | 'completed' | 'error'
  audioData?: Uint8Array
  transcription?: string
  error?: string
  duration?: number
  asrMode?: ASRMode
}

export type ASRMode = 'classic' | 'streaming'

/** Wire format for a cloud ASR request (mirrors the Rust `CloudDialect`). */
export type CloudDialect = 'chat_asr_data_url' | 'chat_openai_audio' | 'openai_transcribe'

/** Recognition language passed to `asr_options.language` (MiMo/Qwen vocabulary). */
export type AsrLanguage = 'auto' | 'zh' | 'en'

export interface ASRConfig {
  lowVolumeMode?: boolean
  /** 麦克风保温：录音结束后保留麦克风与音频管线，消除下一次录音冷启动的头几秒丢字。 */
  micKeepAlive?: boolean
  microphoneDeviceId?: string
  microphoneDeviceLabel?: string
  /** Cloud ASR endpoint (optional; falls back to the LLM MiMo endpoint). */
  cloudEndpoint?: string
  /** Cloud ASR API key (optional; falls back to the LLM MiMo key). */
  cloudApiKey?: string
  /** Cloud ASR model id, default `mimo-v2.5-asr`. */
  cloudModel?: string
  /** Selected provider preset id: `mimo` | `qwen` | `doubao_ark` | `openai` | `custom`. */
  cloudPreset?: string
  /** Request dialect; drives the payload shape (see {@link CloudDialect}). */
  cloudDialect?: CloudDialect
  /** 自定义热词表（人名/术语正词，上限 100 条 × 64 字）；转写与整理工双向纠错。 */
  hotwords?: string[]
  /** 识别语种（`auto` | `zh` | `en`）；明确语种可提升识别准确率。 */
  language?: AsrLanguage
}

export type LLMProvider =
  | 'openai'
  | 'deepseek'
  | 'openrouter'
  | 'tokendance'
  | 'mimo'
  | 'custom-compatible'

export type OpenAIModel = typeof import('./constants').LLM_PROVIDERS.DEFAULT_OPENAI_MODEL

export type DeepSeekModel = (typeof import('./constants').LLM_PROVIDERS.DEEPSEEK_MODELS)[number]

export type OpenRouterModel =
  (typeof import('./constants').LLM_PROVIDERS.OPENROUTER_MODELS)[number]['id']

export type TokenDanceModel =
  (typeof import('./constants').LLM_PROVIDERS.TOKENDANCE_MODELS)[number]['id']

export interface OpenAIConfig {
  apiKey: string
  model: OpenAIModel
}

export interface DeepSeekConfig {
  apiKey: string
  model: DeepSeekModel
}

export interface OpenRouterConfig {
  apiKey: string
  model: OpenRouterModel
}

export interface TokenDanceConfig {
  apiKey: string
  model: TokenDanceModel
}

export interface MimoConfig {
  apiKey: string
  model: string
  endpoint: string
}

export interface CustomCompatibleLLMConfig {
  endpoint: string
  model: string
  apiKey: string
}

/** 口水词清理档位：关 / 仅规则 / 随精炼（LLM）。 */
export type FillerCleanupMode = 'off' | 'rules' | 'llm'

/**
 * 风格预设 id（功能方案设计 3.1）：口述整理 / 选区润色改写的目标文体。
 * `default` = 不产出风格段（与历史行为一致）；`custom` 用 `refineStyleCustom`。
 */
export type RefineStyle =
  | 'default'
  | 'email'
  | 'xiaohongshu'
  | 'weekly'
  | 'brief'
  | 'english-business'
  | 'custom'

export interface LLMRefineConfig {
  enabled: boolean
  provider: LLMProvider
  endpoint: string
  model: string
  apiKey: string
  /** Independently enables cleanup and translation of dictation into TranslationConfig.targetLanguage. */
  translateOutput: boolean
  openai: OpenAIConfig
  deepseek: DeepSeekConfig
  openrouter: OpenRouterConfig
  tokendance: TokenDanceConfig
  mimo: MimoConfig
  custom: CustomCompatibleLLMConfig
  /** 用户词表（人名/术语）；精炼时仅在读音相近且上下文支持时纠正。 */
  userGlossary: string[]
  /** 口水词清理档位。 */
  fillerCleanup: FillerCleanupMode
  /** 风格预设 id：口述整理 / 选区润色改写按指定文体产出。 */
  refineStyle: RefineStyle
  /** 选 `custom` 时的自定义风格描述（上限 500 字）。 */
  refineStyleCustom: string
}

export interface TranslationConfig {
  enabled: boolean
  /** Shared target language used by both selected-text translation and refine output translation. */
  targetLanguage: string
}

export interface HotkeyConfig {
  pttKey: string
  toggleSettings: string
  translateKey: string
}

/**
 * Work-area edge a drop snapped ("docked") to. Reported by Rust
 * `set_overlay_position` and persisted as `app.overlayDocked`, so the value
 * survives a restart.
 */
export type OverlayEdge = 'left' | 'right' | 'top' | 'bottom'

/**
 * 胶囊可见矩形（hover 穿透热区，`set_overlay_hit_rect` 契约）：**逻辑 px**、
 * 相对所在窗口客户区原点（即 `getBoundingClientRect()` 的坐标系）。
 * `null`（命令参数）= 胶囊已消失（卸载 / 隐藏），窗口整只穿透。
 */
export interface OverlayHitRect {
  x: number
  y: number
  width: number
  height: number
}

export interface AppPreferences {
  language: LanguageSetting
  autoLaunch?: boolean
  /** Whether the always-on HUD capsule is visible. Owned by the tray toggle. */
  overlayVisible?: boolean
  /**
   * Work-area edge the capsule is currently docked to, or `null` when it is
   * not docked. Owned by Rust `set_overlay_position` (written on every persist
   * / reset); the overlay renderer reads it once on mount to pick the compact
   * idle-capsule shape after a restart.
   */
  overlayDocked?: OverlayEdge | null
}

export interface LanguageSnapshot {
  setting: LanguageSetting
  /** Rust 已知的语种；"system" 表示还没解析（渲染层用 navigator.language 解析）。 */
  resolved: AppLanguage | 'system'
  locale: string
}

export interface MouseConfig {
  /** Middle mouse button acts as push-to-talk (Windows only). */
  middleClickPtt: boolean
}

/**
 * 侧键 X1/X2 单击落点。`hub` = 唤出选区快捷 hub（以鼠标为环心），
 * 其余是速插面板的初始选中区。
 */
export type PickerFocusAction = 'snippets' | 'clipboard' | 'both' | 'hub'

/**
 * 快速插入面板（鼠标侧键 X1/X2 唤出）配置。侧键接管是 Windows-only；
 * `userSnippets` 是手动管理的常用词（上限 100 条 × 256 字符）。
 */
export interface PickerConfig {
  /** 启用侧键快速插入（只管速插落点；落点为 `hub` 的键不受影响）。 */
  enabled: boolean
  /** X1 单击落点。 */
  x1Action: PickerFocusAction
  /** X2 单击落点。 */
  x2Action: PickerFocusAction
  /** 启用剪贴板采集（本地环形缓冲，只存文本与图片）。 */
  clipboardEnabled: boolean
  /** 剪贴板条数上限（5–100）。 */
  clipboardLimit: number
  /** 自动忽略敏感内容（系统标志 + 内置规则 + 自定义词），不写入本地历史。 */
  clipboardFilterSensitive: boolean
  /** 自定义敏感关键词（不区分大小写子串匹配，上限 100 条 × 64 字符）。 */
  clipboardCustomKeywords: string[]
  /** 命中敏感内容后多少秒自动清空系统剪贴板（0 = 不清空，5–300 秒）。 */
  clipboardClearSystemSeconds: number
  /** 普通剪贴板历史自动过期分钟数（0 = 永不过期，1–10080 分钟）。 */
  clipboardTtlMinutes: number
  /** 从历史转写中学习常用词候选（人工确认才入库）。 */
  learnSnippets: boolean
  /** 手动管理的常用词。 */
  userSnippets: string[]
  /** 面板窗口逻辑宽度（240–720，拖面板右缘把手调整，持久记忆）。 */
  panelWidth: number
}

/** 文本注入模式（功能方案设计 2.2）：`auto` = paste → type → clipboard 逐级兜底。 */
export type InjectMode = 'auto' | 'paste' | 'type' | 'clipboard'

/** 文本注入兼容回退配置（`inject` 段）。 */
export interface InjectConfig {
  mode: InjectMode
  /** 流式打字机：ASR 增量逐段打进焦点（仅纯转写生效，见 Rust `stream_typing_allowed`）。 */
  streamTyping: boolean
}

/** 历史记录保留时长配置（`history` 段，四类历史共用）。 */
export interface HistoryConfig {
  /** 保留天数：`0` = 永久保留，`1..=3650` = 保留最近 N 天（默认 90 天）。 */
  retentionDays: number
}

export interface AppConfig {
  app: AppPreferences
  asr: ASRConfig
  llmRefine: LLMRefineConfig
  hotkey: HotkeyConfig
  translation: TranslationConfig
  mouse?: MouseConfig
  picker?: PickerConfig
  inject?: InjectConfig
  history?: HistoryConfig
}

export type LinuxDesktopSession = 'omarchy' | 'hyprland' | 'wayland' | 'x11' | 'other'

export interface LinuxIntegrationStatus {
  supported: boolean
  available: boolean
  installed: boolean
  connected: boolean
  needsRepair: boolean
  session: LinuxDesktopSession
  configPath: string
  backupPath: string
  conflicts: string[]
  error?: string
}

export type HistoryKind = 'voice' | 'translate' | 'polish' | 'explain'
export type ActionHistoryKind = 'translate' | 'polish' | 'explain'
export type ActionSource = 'hub' | 'hotkey' | 'dictation'

export interface ActionTokenUsage {
  promptTokens: number
  completionTokens: number
  totalTokens: number
  estimated?: boolean
}

export interface HistoryItem {
  id: string
  text: string
  timestamp: number
  duration?: number
  /** `selection` = 旧版选区动作替换前的原文快照（语音识别历史读取已过滤）；缺省 = 语音听写。 */
  source?: string
}

export interface ActionHistoryItem {
  id: string
  kind: ActionHistoryKind
  timestamp: number
  /** 输入原文（选中文字）。 */
  original: string
  /** 输出结果（译文 / 润色结果 / 解释说明）。 */
  result: string
  /** 仅翻译历史携带目标语言。 */
  targetLanguage?: string
  /** 触发来源（`hub` / `hotkey` / `dictation`）；旧记录缺省。 */
  source?: ActionSource
  /** 本次 LLM 调用 Token 消耗；旧记录缺省。 */
  usage?: ActionTokenUsage
}

export interface UpdateInfo {
  hasUpdate: boolean
  latestVersion: string
  releaseUrl: string
  releaseNotes: string
  error?: string
}

/** Which root the app stores its data under (mirrors the Rust `StorageRoot`). */
export type StorageRootKind = 'appData' | 'portable'

export interface StorageStatus {
  /** Which root this process is using (stable until the next launch). */
  kind: StorageRootKind
  /** Absolute path of the active data root. */
  root: string
  /** The root the settings switch button would migrate to. */
  target: StorageRootKind
  /** Directory containing the executable, or `''` when it is unknown. */
  exeDir: string
}

export type LogLevel = 'debug' | 'info' | 'warn' | 'error'

export interface LogEntryPayload {
  level: LogLevel
  message: string
  scope?: string
  data?: unknown
}

export interface LogTailOptions {
  maxBytes?: number
}

export interface RefineConnectionResult {
  ok: boolean
  message?: string
}

export interface TokenDanceAuthResult {
  ok: boolean
  message?: string
}

export interface RecordingStartPayload {
  sessionId: string
  microphoneDeviceId?: string
  asrMode: ASRMode
  lowVolumeMode?: boolean
  /** 麦克风保温开关（会话结束是否保留麦克风管线），由 Rust 侧配置下发。 */
  micKeepAlive?: boolean
}

export interface AudioChunkPayload {
  sessionId: string
  chunkIndex: number
  isFinal: boolean
  mimeType: string
  buffer: ArrayBuffer
}

export interface StreamingAudioFramePayload {
  sessionId: string
  sequence: number
  sampleRate: number
  buffer: ArrayBuffer
}

export interface StreamingAudioEndPayload {
  sessionId: string
  sequence: number
}

export const IPC_CHANNELS = {
  CONFIG_GET: 'config:get',
  CONFIG_SET: 'config:set',
  CONFIG_SECRET_GET: 'config:secret:get',
  CONFIG_REFINE_TEST: 'config:refine:test',
  TOKENDANCE_AUTH_CONNECT: 'tokendance:auth:connect',
  APP_LANGUAGE_GET: 'app:language:get',
  APP_LANGUAGE_CHANGED: 'app:language:changed',
  LINUX_INTEGRATION_STATUS: 'linux-integration:status',
  LINUX_INTEGRATION_INSTALL: 'linux-integration:install',
  LINUX_INTEGRATION_REMOVE: 'linux-integration:remove',

  SESSION_START: 'session:start',
  SESSION_STOP: 'session:stop',
  SESSION_STATUS: 'session:status',
  AUDIO_DATA: 'audio:data',
  STREAMING_AUDIO_FRAME: 'streaming-audio:frame',
  STREAMING_AUDIO_END: 'streaming-audio:end',
  ERROR: 'error',

  HOTKEY_REGISTER: 'hotkey:register',
  HOTKEY_UNREGISTER: 'hotkey:unregister',

  NOTIFICATION_SHOW: 'notification:show',

  OVERLAY_SHOW: 'overlay:show',
  OVERLAY_HIDE: 'overlay:hide',
  OVERLAY_UPDATE: 'overlay:update',
  OVERLAY_AUDIO_LEVEL: 'overlay:audio-level',

  HISTORY_GET: 'history:get',
  HISTORY_CLEAR: 'history:clear',
  HISTORY_DELETE: 'history:delete',

  CHECK_FOR_UPDATES: 'update:check',
  GET_UPDATE_STATUS: 'update:get-status',
  GET_APP_VERSION: 'app:version',
  OPEN_EXTERNAL: 'app:open-external',

  CANCEL_SESSION: 'session:cancel',

  LOG_GET_TAIL: 'log:get-tail',
  LOG_OPEN_FOLDER: 'log:open-folder',
  LOG_WRITE: 'log:write',

  TRANSLATION_TRIGGER: 'translation:trigger',
} as const

/** `idle` is the always-on standby capsule: shown at startup and after every session. */
export type OverlayStatus = 'idle' | 'recording' | 'processing' | 'success' | 'error'
export type OverlayProcessingStage = 'transcribing' | 'refining' | 'translating'

/**
 * Pipeline fallback surfaced on the success flash: a stage silently degraded
 * and the injected text is not what the enabled features promised.
 */
export type OverlayFallbackNote = 'refine-failed' | 'translate-failed' | 'inject-failed'

export interface OverlayState {
  status: OverlayStatus
  message?: string
  processingStage?: OverlayProcessingStage
  processingTotalStages?: 1 | 2
  transcript?: string
  note?: OverlayFallbackNote
}

export type IPCChannel = (typeof IPC_CHANNELS)[keyof typeof IPC_CHANNELS]
