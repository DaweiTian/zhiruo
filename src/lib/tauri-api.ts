/**
 * Tauri bridge that exposes the same `window.electronAPI` surface as the
 * Electron preload, so existing React components keep working.
 */
import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type {
  ActionHistoryItem,
  ActionHistoryKind,
  AppConfig,
  HistoryItem,
  LanguageSnapshot,
  LinuxIntegrationStatus,
  LLMRefineConfig,
  LogEntryPayload,
  LogTailOptions,
  OverlayEdge,
  OverlayHitRect,
  OverlayState,
  RefineConnectionResult,
  RecordingStartPayload as SharedRecordingStartPayload,
  StorageStatus,
  StorageRootKind,
  UpdateInfo,
} from '@/shared/types'
import type { StoredDictationStats } from '@/lib/stats'

export interface RecordingStartPayload extends SharedRecordingStartPayload {
  mode?: string
  microphoneDeviceId?: string
  lowVolumeMode?: boolean
  micKeepAlive?: boolean
}

export interface AudioChunkPayload {
  sessionId: string
  chunkIndex: number
  isFinal: boolean
  mimeType: string
  buffer: ArrayBuffer | ArrayBufferView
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

/**
 * Result of `set_config`: the fully persisted (masked) config plus whether the
 * hotkey accelerators were rolled back in the main process because the new ones
 * could not be registered. On rollback the renderer must overwrite its hotkey
 * state with `config.hotkey` and clear the dirty flag.
 */
export interface SetConfigResult {
  config: AppConfig
  hotkeyRolledBack: boolean
}

/** `hub-update` 事件载荷（Rust `hub::emit_hub`，选区快捷动作面板状态流）。 */
export interface HubUpdatePayload {
  status: 'idle' | 'capturing' | 'empty' | 'ready' | 'error'
  /** 会话代际（Rust `open_gen`）。 */
  gen?: number
  /** 渲染就绪确认令牌：前端绘制完成后经 `hubReady(readySeq)` 通知宿主显窗。 */
  readySeq?: number
  /** 胶囊贴边；`null` / 缺省 = 自由悬浮（完整圆环）。 */
  dockEdge?: OverlayEdge | null
  /**
   * 环心相对 hub 窗口左上角的偏移（webview CSS px）。窗口钳进工作区后
   * 不再居中压胶囊，渲染层据此平移 viewBox 把圆环钉回胶囊中心。
   */
  ringCenter?: { x: number; y: number }
  /** 选区预览（ready 时携带，最多 80 字符）。 */
  preview?: string
  /** 失败提示（error 时携带）。 */
  message?: string
  /**
   * 轻提醒形态（empty / 捕获期 error 携带）：只画锚点旁的状态胶囊，
   * **不画圆环**。空选区显示 0.3s 后自动收窗。
   */
  notice?: boolean
}

/** `result-update` 事件载荷（Rust `result_popup`，独立结果浮窗状态流）。 */
export interface ResultUpdatePayload {
  phase: 'hidden' | 'processing' | 'ready' | 'error'
  /** 独立任务代际（与 Hub 的 `open_gen` 解耦）。 */
  jobId?: number
  /** 正在后台执行的 LLM 任务代际（可与当前展示的旧结果 `jobId` 不同）。 */
  processingJobId?: number | null
  /** 当前动作 id：`translate` / `polish` / `explain`。 */
  action?: string
  /** 翻译目标语言（翻译动作时携带，用于标题徽章展示）。 */
  targetLanguage?: string | null
  /** 触发本次动作的原选中文本（保留过程数据）。 */
  original?: string
  /** 翻译 / 润色 / 解释结果正文（phase = ready 时携带）。 */
  content?: string
  /** 失败提示（phase = error 时携带）。 */
  message?: string
  /** 额外状态说明（如快捷键替换失败转入结果浮窗的提示）。 */
  note?: string
  /** 是否提供「插入 / 替换」按钮（translate / polish 为 true，explain 为 false）。 */
  canInsert?: boolean
  /** 保留旧结果的同时后台正在执行新任务（顶栏轻量提示，不清空旧结果）。 */
  processingInBackground?: boolean
}

/** 最近剪贴板条目（自建环形缓冲，最新在前）。 */
export interface PickerClipboardEntry {
  /** 文本条目正文；图片条目为空串（内容在 `image` 指向的文件里）；双载荷条目存正文。 */
  text: string
  /** Unix 毫秒。 */
  timestamp: number
  /** 条目类型：文本 / 图片 / 图文双载荷（Excel、WPS 复制单元格；旧宿主缺省按 `text`）。 */
  kind?: 'text' | 'image' | 'both'
  /** 有图条目键（`<指纹>.png`）：纯图 / 双载荷的删除、固定与图片插入寻址用。 */
  image?: string
  /** 图片像素宽高。 */
  width?: number
  height?: number
  /** 图片缩略图 data URL（面板预览；文件缺失时无）。 */
  thumb?: string
}

/**
 * `inject-fallback` 事件载荷（文本注入兼容回退，设计 2.2）：注入只落到
 * 剪贴板（`copied`，clipboard 模式 / auto 兜底）或彻底失败（`failed`，
 * 文本已尽力留在剪贴板）时由 HUD 软提示用户手动粘贴。不带正文。
 */
export interface InjectFallbackPayload {
  reason: 'copied' | 'failed'
}

/** `capsule-hint` 事件载荷：待机胶囊旁的任意文案软提示（缺 Key / 热键回退等）。 */
export interface CapsuleHintPayload {
  message: string
}

/** 快速插入面板数据（`picker-update` 事件 / `get_picker_data` 返回同形）。 */
export interface PickerUpdatePayload {
  /** 打开面板的侧键落点：X1/X2 默认区域。 */
  focus?: 'snippets' | 'clipboard' | 'both'
  /** 打开代际（Rust `open_gen`，0 = 关闭）：变化 = 面板重新弹出，渲染层据此重播入场动画。 */
  gen?: number
  /** 常用词（`picker.userSnippets`，面板按最近使用排序）。 */
  snippets?: string[]
  /** 最近剪贴板（最新在前）。 */
  clipboard?: PickerClipboardEntry[]
}

type Unsub = () => void

function detectPlatform(): string {
  const ua = navigator.userAgent.toLowerCase()
  if (ua.includes('mac')) return 'darwin'
  if (ua.includes('win')) return 'win32'
  return 'linux'
}

function listenAsync<T>(event: string, cb: (payload: T) => void): Unsub {
  let unlisten: UnlistenFn | null = null
  let cancelled = false
  listen<T>(event, (e) => cb(e.payload))
    .then((fn) => {
      if (cancelled) fn()
      else unlisten = fn
    })
    .catch(() => {
      /* 订阅失败（无宿主 / IPC 异常）不得成为 unhandledrejection */
    })
  return () => {
    cancelled = true
    unlisten?.()
  }
}

export const tauriApi = {
  platform: detectPlatform(),

  // config
  getConfig: () => invoke<AppConfig>('get_config'),
  setConfig: (config: Partial<AppConfig>) => invoke<SetConfigResult>('set_config', { config }),
  testRefineConnection: (config: LLMRefineConfig) =>
    invoke<RefineConnectionResult>('test_refine_connection', { config }),
  connectTokenDance: () => invoke<{ ok: boolean; message?: string }>('connect_token_dance'),
  getAppLanguage: () => invoke<LanguageSnapshot>('get_app_language'),
  setAppLanguage: (language: string) => invoke<void>('set_app_language', { language }),
  /** 渲染层把解析后的语种（zh|en）回推给 Rust：托盘菜单措辞跟随界面语言。 */
  reportResolvedLanguage: (language: string) =>
    invoke<void>('report_resolved_language', { language }),
  onAppLanguageChanged: (cb: (snapshot: LanguageSnapshot) => void): Unsub =>
    listenAsync('app-language-changed', cb),
  // set_config 成功后由 Rust 广播（脱敏配置）：后台录音窗据此即时启停
  // 麦克风保温管线、跟随麦克风设备切换，不等下一次会话才生效。
  onConfigUpdated: (cb: (config: AppConfig) => void): Unsub => listenAsync('config-updated', cb),
  getLinuxIntegrationStatus: () => invoke<LinuxIntegrationStatus>('get_linux_integration_status'),
  installLinuxIntegration: () => invoke<LinuxIntegrationStatus>('install_linux_integration'),
  removeLinuxIntegration: () => invoke<LinuxIntegrationStatus>('remove_linux_integration'),

  // session
  startSession: () => invoke<void>('start_session'),
  stopSession: () => invoke<string>('stop_session'),
  getSessionStatus: () => invoke<string>('get_session_status'),
  cancelSession: () => invoke<void>('cancel_session'),

  // history (voice recognition + translate / polish / explain)
  getHistory: () => invoke<HistoryItem[]>('get_history'),
  clearHistory: () => invoke<void>('clear_history'),
  deleteHistoryItem: (id: string) => invoke<boolean>('delete_history_item', { id }),
  getActionHistory: (kind: ActionHistoryKind) =>
    invoke<ActionHistoryItem[]>('get_action_history', { kind }),
  clearActionHistory: (kind: ActionHistoryKind) => invoke<void>('clear_action_history', { kind }),
  deleteActionHistoryItem: (kind: ActionHistoryKind, id: string) =>
    invoke<boolean>('delete_action_history_item', { kind, id }),
  onHistoryUpdated: (cb: () => void): Unsub => listenAsync('history-updated', () => cb()),
  onActionHistoryUpdated: (cb: (payload: { kind?: string }) => void): Unsub =>
    listenAsync('action-history-updated', cb),
  onStatsUpdated: (cb: () => void): Unsub => listenAsync('stats-updated', () => cb()),

  // lifetime stats (independent store; history deletion/pruning never resets it)
  getStats: () => invoke<StoredDictationStats>('get_stats'),

  // hotkeys (registration is handled in Rust)
  registerHotkey: async () => true,
  unregisterHotkey: async () => undefined,
  // While the settings hotkey recorder is capturing, Rust ignores PTT/translate
  // global hotkey presses so recorded combos cannot trigger actions.
  setHotkeyCaptureActive: (active: boolean) =>
    invoke<void>('set_hotkey_capture_active', { active }),

  // events
  onSessionStatus: (cb: (status: string) => void): Unsub => listenAsync('session-status', cb),
  onTranscription: (cb: (text: string) => void): Unsub => listenAsync('transcription', cb),
  // Rust emits `{ message }` on the `error` channel (see commands.rs emit_session_error),
  // so unwrap the envelope here and keep the Electron-era string surface intact.
  onError: (cb: (error: string) => void): Unsub =>
    listenAsync<string | { message?: string }>('error', (payload) => {
      cb(typeof payload === 'string' ? payload : (payload?.message ?? ''))
    }),

  onStartRecording: (cb: (payload: RecordingStartPayload) => void): Unsub =>
    listenAsync('start-recording', cb),
  onStopRecording: (cb: () => void): Unsub => listenAsync('stop-recording', () => cb()),
  // fire-and-forget 通道：吞掉拒绝，避免 unhandledrejection 洪水
  // （sendAudioLevel 在录音期每帧一发，见 log() 处的同类注释）
  sendAudioChunk: (payload: AudioChunkPayload) => {
    // 显式取视图的 byteOffset/byteLength，避免把 TypedArray 的整段底层 buffer 序列化出去
    const bytes =
      payload.buffer instanceof ArrayBuffer
        ? new Uint8Array(payload.buffer)
        : new Uint8Array(
            payload.buffer.buffer,
            payload.buffer.byteOffset,
            payload.buffer.byteLength,
          )
    void invoke('send_audio_chunk', {
      payload: {
        sessionId: payload.sessionId,
        chunkIndex: payload.chunkIndex,
        isFinal: payload.isFinal,
        mimeType: payload.mimeType,
        buffer: Array.from(bytes),
      },
    }).catch(() => {})
  },
  sendStreamingAudioFrame: (payload: StreamingAudioFramePayload) => {
    void invoke('send_streaming_audio_frame', {
      payload: {
        sessionId: payload.sessionId,
        sequence: payload.sequence,
        sampleRate: payload.sampleRate,
        buffer: Array.from(new Uint8Array(payload.buffer)),
      },
    }).catch(() => {})
  },
  sendStreamingAudioEnd: (payload: StreamingAudioEndPayload) => {
    void invoke('send_streaming_audio_end', { payload }).catch(() => {})
  },
  sendError: (error: string) => {
    void invoke('send_error', { error }).catch(() => {})
  },
  sendAudioLevel: (level: number) => {
    void invoke('send_audio_level', { level }).catch(() => {})
  },

  onOverlayUpdate: (cb: (state: OverlayState) => void): Unsub => listenAsync('overlay-update', cb),
  onAudioLevel: (cb: (level: number) => void): Unsub => listenAsync('audio-level', cb),

  setIgnoreMouseEvents: (ignore: boolean) => {
    void invoke('set_ignore_mouse_events', { ignore }).catch(() => {})
  },

  // Overlay 窗口按内容尺寸缩放：渲染层测量胶囊实际尺寸后调用，Rust 侧
  // `set_overlay_size` 负责钳制尺寸合法性并保持窗口底部居中（W1 点击死区修复）。
  setOverlaySize: (width: number, height: number) =>
    invoke<void>('set_overlay_size', { width, height }),

  // Overlay 窗口位置持久化：渲染层在拖拽释放后把物理像素坐标发给 Rust，
  // Rust 负责贴边吸附、工作区钳制、持久化；传 null, null 表示重置为底部居中。
  // 返回值 = 本次落位是否「吸附贴边」：`'left' | 'right' | 'top' | 'bottom'` 表示吸附到了
  // 该工作区边（docked，HUD 待机胶囊渲染紧凑形态），`null` 表示超磁性阈值仅钳制落位 /
  // 重置分支（保持全形）。旧调用忽略返回值也不受影响（向后兼容）。
  setOverlayPosition: (
    x: number | null,
    y: number | null,
    // 可选：可见胶囊的实际尺寸（逻辑 px，DOM offsetWidth/offsetHeight）。Rust 据此做
    // 「胶囊贴边」吸附；缺省（或 malformed）回退按窗口外框吸附的旧行为。
    capsule?: { width: number; height: number },
  ) => invoke<OverlayEdge | null>('set_overlay_position', { x, y, capsule: capsule ?? null }),

  // hover 穿透热区：把「胶囊可见矩形」（逻辑 px、相对窗口客户区原点，
  // getBoundingClientRect 口径）推给 Rust 的 mouse.rs 悬停检测；`null` = 胶囊已
  // 消失（卸载 / 隐藏）→ 窗口整只穿透。仅 overlay / session 两窗可调（Rust 按调用
  // 窗口 label 归属，其余一律拒绝）。矩形之外的点击 / 滚轮都穿透到下层应用。
  setOverlayHitRect: (rect: OverlayHitRect | null) =>
    invoke<void>('set_overlay_hit_rect', { rect }),

  // hover 穿透交互锁：手势在途（pending / holding / dragging / latched / 录音中）
  // 期间置 true，锁定窗口不穿透（hover 翻转不得撕裂手势），状态机回 idle 才放开。
  setOverlayHoverGrab: (grabbed: boolean) => invoke<void>('set_overlay_hover_grab', { grabbed }),

  // updates
  checkForUpdates: () => invoke<UpdateInfo>('check_for_updates'),
  getUpdateStatus: () => invoke<UpdateInfo | null>('get_update_status'),
  getAppVersion: () => invoke<string>('get_app_version'),
  openExternal: (url: string) => invoke('open_external', { url }),

  // logs
  getLogTail: (options?: LogTailOptions) => invoke<string>('get_log_tail', { options }),
  openLogFolder: () => invoke('open_log_folder'),
  log: (entry: LogEntryPayload) => {
    // fire-and-forget：必须吞掉拒绝——浏览器预览（dev:vite，无 Tauri 宿主）下 invoke
    // 必然拒绝，而丢弃的 rejected promise 会经 unhandledrejection → logger 的
    // console 包装器再次写日志，形成无限刷屏循环。
    void invoke('log', { entry }).catch(() => {
      /* 日志通道不可用时静默降级 */
    })
  },

  // storage root (portable `<exe_dir>\data` vs default `%APPDATA%\voice-key`)
  getStorageStatus: () => invoke<StorageStatus>('get_storage_status'),
  switchStorageRoot: (target: StorageRootKind) => invoke<void>('switch_storage_root', { target }),

  // extras used by Tauri build
  showSettingsWindow: () => invoke('show_settings_window'),
  refineText: (text: string) => invoke<string>('refine_text', { text }),
  translateText: (text: string, targetLanguage: string) =>
    invoke<string>('translate_text', { text, targetLanguage }),

  // Selection quick-action hub (right-click on the resident capsule / mouse side button).
  // `center` = 可见胶囊中心（物理像素，渲染层测量）；缺省时 Rust 回退
  // overlay 窗口中心。点击动作后 Hub 立即关闭，结果交由独立 result 浮窗展示。
  openSelectionHub: (center?: { x: number; y: number }) =>
    invoke('open_selection_hub', {
      centerX: center?.x ?? null,
      centerY: center?.y ?? null,
    }),
  closeSelectionHub: () => invoke('close_selection_hub'),
  getHubState: () => invoke<HubUpdatePayload>('get_hub_state'),
  hubReady: (token: number) => invoke<void>('hub_ready', { token }),
  /** `targetLanguage` 仅翻译动作：hub 语言选择器选定的目标语言（可选）。 */
  runSelectionHubAction: (action: string, targetLanguage?: string) =>
    invoke('run_selection_hub_action', { action, targetLanguage: targetLanguage ?? null }),
  copyText: (text: string) => invoke<void>('copy_text', { text }),
  onHubUpdate: (cb: (payload: HubUpdatePayload) => void): Unsub => listenAsync('hub-update', cb),

  // Independent selection result floating popup (`result` window — never auto-closes on blur).
  getResultState: () => invoke<ResultUpdatePayload>('get_result_state'),
  closeResultPopup: (jobId?: number) =>
    invoke<void>('close_result_popup', { jobId: jobId ?? null }),
  cancelResultJob: (jobId: number) => invoke<void>('cancel_result_job', { jobId }),
  insertResultContent: (jobId: number) => invoke<string>('insert_result_content', { jobId }),
  markResultUserMoved: () => invoke<void>('mark_result_user_moved'),
  onResultUpdate: (cb: (payload: ResultUpdatePayload) => void): Unsub =>
    listenAsync('result-update', cb),

  // Quick-insert picker (mouse side buttons X1/X2).
  // `picker-update` 可能先于渲染层监听器到达（面板首开竞态），挂载时拉
  // 一份 `getPickerData` 兜底。
  getPickerData: () => invoke<PickerUpdatePayload>('get_picker_data'),
  closePickerPanel: () => invoke('close_picker_panel'),
  /** 通知宿主新代际面板数据已渲染并测量完成，可立即展示窗口并开始柔和淡入。 */
  pickerReady: (gen: number) => invoke('picker_ready', { gen }),
  pickerInsert: (text: string) => invoke('picker_insert', { text }),
  // 图片条目插入：写回剪贴板 + 平台粘贴键（键 = `PickerClipboardEntry.image`）。
  pickerInsertImage: (key: string) => invoke('picker_insert_image', { key }),
  // 拖面板右缘把手调宽（逻辑 px）：拖动中传 `persist: false` 只调形，
  // 松手传 `true` 落盘 `picker.panelWidth`。返回实际生效（夹取后）的宽度。
  setPickerWidth: (width: number, persist: boolean) =>
    invoke<number>('set_picker_width', { width, persist }),
  onPickerUpdate: (cb: (payload: PickerUpdatePayload) => void): Unsub =>
    listenAsync('picker-update', cb),
  onPickerClosing: (cb: (gen: number) => void): Unsub =>
    listenAsync<{ gen?: number }>('picker-closing', (payload) => {
      if (typeof payload?.gen === 'number') cb(payload.gen)
    }),
  getSnippetCandidates: () => invoke<string[]>('get_snippet_candidates'),
  confirmSnippetCandidate: (text: string) =>
    invoke<string[]>('confirm_snippet_candidate', { text }),
  clearClipboardHistory: () => invoke('clear_clipboard_history'),
  // Picker row actions (0.11)：删除剪贴板单条 / 固定（移动）进常用词 / 移除常用词。
  // `deleteClipboardEntry` 的入参是条目键（文本条目 = 正文，图片 / 双载荷 = 文件名）。
  deleteClipboardEntry: (key: string) => invoke('delete_clipboard_entry', { key }),
  // `key` = 条目寻址键（固定是移动语义，进常用词后按同键移出剪贴板历史）；
  // 省略回退 `text`（纯文本条目两者同值）。
  pinClipboardEntry: (text: string, key?: string) =>
    invoke<string[]>('pin_clipboard_entry', { text, key }),
  removeUserSnippet: (text: string) => invoke<string[]>('remove_user_snippet', { text }),
  // 文本注入兼容回退（设计 2.2）：注入只落剪贴板 / 失败时的 HUD 软提示。
  onInjectFallback: (cb: (payload: InjectFallbackPayload) => void): Unsub =>
    listenAsync('inject-fallback', cb),
  onCapsuleHint: (cb: (payload: CapsuleHintPayload) => void): Unsub =>
    listenAsync('capsule-hint', cb),
  /** 主窗引导提示（非错误）：如「请在其他应用中按住说话」。 */
  onHint: (cb: (payload: { message?: string }) => void): Unsub => listenAsync('hint', cb),
  /** 胶囊轻闪：无状态变更，仅重播徽章弹动（处理中再次触发 PTT 的反馈）。 */
  onCapsuleNudge: (cb: () => void): Unsub => listenAsync('capsule-nudge', () => cb()),
}

export type ElectronAPI = typeof tauriApi

export function installTauriApi(): void {
  ;(window as unknown as { electronAPI: ElectronAPI }).electronAPI = tauriApi
}
