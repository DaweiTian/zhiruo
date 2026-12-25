import { ReactNode, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  BookOpen,
  CheckCircle2,
  XCircle,
  AlertTriangle,
  Sparkles,
  SlidersHorizontal,
  Mic,
  ScrollText,
  Activity,
  Info,
  Plug,
  RefreshCw,
  Cloud,
  HardDrive,
  History,
  Languages,
  Monitor,
  KeyRound,
  MousePointer,
  Palette,
  ClipboardPaste,
  Search,
  X,
  CornerDownLeft,
} from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { toast } from 'sonner'
import { type LanguageSetting } from '@/shared/i18n'
import {
  DEFAULT_HISTORY_RETENTION_DAYS,
  LOG_FILE_MAX_SIZE_MB,
  LOG_RETENTION_DAYS,
  LLM_PROVIDERS,
  MAX_HISTORY_RETENTION_DAYS,
  MICROPHONE_INPUT,
  STORED_SECRET_PLACEHOLDER,
  TRANSLATION,
  TARGET_LANGUAGES,
} from '@/shared/constants'
import { normalizeRefineBaseUrl } from '@/shared/refine-url'
import {
  CUSTOM_RETENTION_SELECT_VALUE,
  isHistoryConfigDirty,
  isHistoryRetentionPreset,
  normalizeHistoryConfig,
  normalizeHistoryRetentionDays,
} from '@/lib/history-utils'
import {
  CLOUD_ASR_DIALECTS,
  CLOUD_ASR_PRESETS,
  applyCloudAsrPreset,
  getCloudAsrPreset,
} from '@/shared/cloud-asr'
import { storageKindLabelKey, storageSwitchLabelKey } from '@/shared/storage'
import {
  defaultLLMRefineConfig,
  normalizeFillerCleanup,
  normalizeLLMRefineConfig,
  normalizeRefineStyle,
  normalizeRefineStyleCustom,
  normalizeUserGlossary,
  resolveLLMConnection,
  MAX_REFINE_STYLE_CUSTOM_LENGTH,
  MAX_SNIPPET_LENGTH,
  REFINE_STYLES,
} from '@/shared/llm-config'
import type {
  AppConfig,
  AsrLanguage,
  CloudDialect,
  FillerCleanupMode,
  InjectMode,
  LLMRefineConfig,
  LLMProvider,
  LinuxIntegrationStatus,
  PickerConfig,
  PickerFocusAction,
  RefineStyle,
  StorageStatus,
  TranslationConfig,
  UpdateInfo,
} from '@/shared/types'
import { LogViewerDialog } from '@/components/LogViewerDialog'
import { HotkeySettings } from '@/components/HotkeySettings'
import { Alert, AlertDescription } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import { Switch } from '@/components/ui/switch'
import { Textarea } from '@/components/ui/textarea'
import { cn } from '@/lib/utils'
import { useTheme, THEME_OPTIONS } from '@/lib/useTheme'
import { useCapsuleSkin } from '@/lib/useCapsuleSkin'
import { validateHotkey } from '@/lib/hotkey-utils'
import { ChangelogDialog } from '@/components/ChangelogDialog'
import { AccentSelector } from '@/components/AccentSelector'
import Pet from '@/components/Pet'
import {
  applyPersistedHotkeyState,
  applyPersistedSecretState,
  getRefineConnectionFingerprint,
  invalidateRefineConnection,
  isAsrConfigDirty,
  isRefineConfigComplete,
  isRefineConnectionCacheFresh,
  markRefineConnectionValidated,
  normalizeClipboardCustomKeywords,
  normalizeInjectConfig,
  normalizePickerConfig,
  normalizeRendererConfig,
  reconcileRefineFeaturesAfterConnectionChange,
  resolveMicrophoneDeviceMigration,
  type RefineConnectionValidationCache,
  type RefineFeatureFlags,
} from './settings-config'
import {
  buildSettingsSearchIndex,
  searchSettingsEntries,
  splitHighlightSegments,
  summarizeMatchedSections,
  type SettingsPlatform,
  type SettingsSearchEntry,
  type SettingsSearchItemSpec,
  type SettingsSectionId,
  type SettingsSectionMeta,
} from '@/lib/settings-search'

const AUTO_SAVE_DELAY_MS = 700
const NO_MICROPHONE_SELECT_VALUE = '__no-microphones__'

type AudioInputDevice = {
  deviceId: string
  label: string
  identityLabel: string
}

const defaultTranslationConfig: TranslationConfig = {
  enabled: TRANSLATION.ENABLED,
  targetLanguage: TRANSLATION.TARGET_LANGUAGE,
}

type TestStatus = {
  type: 'success' | 'error'
  message: string
} | null

type SaveStatus = {
  state: 'saving' | 'success' | 'error' | 'invalid'
  message: string
} | null

function isAppPreferencesDirty(current: AppConfig['app'], original: AppConfig['app']): boolean {
  // language 也在内：`handleAppLanguageChange` 单独保存失败时靠 dirty 让
  // 自动保存 / 卸载 flush 重试（0.15 审计——此前只看 autoLaunch，失败即失联）。
  return (
    (current.autoLaunch ?? false) !== (original.autoLaunch ?? false) ||
    (current.language ?? 'system') !== (original.language ?? 'system')
  )
}

function isLlmRefineDirty(current: LLMRefineConfig, original: LLMRefineConfig): boolean {
  return (
    JSON.stringify(normalizeLLMRefineConfig(current)) !==
    JSON.stringify(normalizeLLMRefineConfig(original))
  )
}

function isHotkeyConfigDirty(current: AppConfig['hotkey'], original: AppConfig['hotkey']): boolean {
  return (
    current.pttKey !== original.pttKey ||
    current.toggleSettings !== original.toggleSettings ||
    current.translateKey !== original.translateKey
  )
}

function isTranslationConfigDirty(
  current: TranslationConfig,
  original: TranslationConfig,
): boolean {
  return current.enabled !== original.enabled || current.targetLanguage !== original.targetLanguage
}

function isMouseConfigDirty(current: AppConfig['mouse'], original: AppConfig['mouse']): boolean {
  return (current?.middleClickPtt ?? false) !== (original?.middleClickPtt ?? false)
}

function isPickerConfigDirty(current: AppConfig['picker'], original: AppConfig['picker']): boolean {
  return (
    JSON.stringify(normalizePickerConfig(current)) !==
    JSON.stringify(normalizePickerConfig(original))
  )
}

function isInjectConfigDirty(current: AppConfig['inject'], original: AppConfig['inject']): boolean {
  const a = normalizeInjectConfig(current)
  const b = normalizeInjectConfig(original)
  return a.mode !== b.mode || a.streamTyping !== b.streamTyping
}

/** Select 值 → 注入模式字面量：非法值退回 `auto`（命令边界不可信）。 */
function toInjectMode(value: string): InjectMode {
  return value === 'paste' || value === 'type' || value === 'clipboard' ? value : 'auto'
}

/** Select 值 → 落点字面量：非法值退回默认（命令边界不可信，包括 DOM 事件值）。 */
function toPickerFocusAction(value: string): PickerFocusAction {
  return value === 'snippets' || value === 'clipboard' || value === 'both' || value === 'hub'
    ? value
    : 'snippets'
}

/**
 * A stored API key is shown as a selectable placeholder. If the user inserts text without
 * replacing the whole selection (paste/mid-string caret), the placeholder plus the new text would
 * otherwise be saved as the key. Strip the placeholder characters so only the fresh input remains.
 */
function stripStoredSecretPlaceholder(nextValue: string, previousValue: string): string {
  if (
    previousValue === STORED_SECRET_PLACEHOLDER &&
    nextValue.includes(STORED_SECRET_PLACEHOLDER)
  ) {
    return nextValue.split(STORED_SECRET_PLACEHOLDER).join('')
  }
  return nextValue
}

function mergeConfigPatch(config: AppConfig, patch: Partial<AppConfig>): AppConfig {
  return {
    ...config,
    app: patch.app ? { ...config.app, ...patch.app } : config.app,
    asr: patch.asr ? { ...config.asr, ...patch.asr } : config.asr,
    llmRefine: patch.llmRefine
      ? normalizeLLMRefineConfig({ ...config.llmRefine, ...patch.llmRefine })
      : config.llmRefine,
    hotkey: patch.hotkey ? { ...config.hotkey, ...patch.hotkey } : config.hotkey,
    translation: patch.translation
      ? { ...config.translation, ...patch.translation }
      : config.translation,
    mouse: patch.mouse ? { ...config.mouse, ...patch.mouse } : config.mouse,
    picker: patch.picker
      ? normalizePickerConfig({ ...config.picker, ...patch.picker })
      : config.picker,
    inject: patch.inject ? { ...config.inject, ...patch.inject } : config.inject,
    history: patch.history
      ? normalizeHistoryConfig({ ...config.history, ...patch.history })
      : normalizeHistoryConfig(config.history),
  }
}

function InlineFeedback({
  status,
  className = '',
  testId,
}: {
  status: TestStatus | SaveStatus
  className?: string
  testId?: string
}) {
  if (!status) return null

  const isSaveStatus = 'state' in status
  const isSuccess = isSaveStatus ? status.state === 'success' : status.type === 'success'
  const isSaving = isSaveStatus ? status.state === 'saving' : false
  const isError = isSaveStatus
    ? status.state === 'error' || status.state === 'invalid'
    : status.type === 'error'

  return (
    <Alert variant={isError ? 'destructive' : 'default'} className={className} data-testid={testId}>
      {isSaving ? (
        <div className="mt-0.5 h-4 w-4 animate-spin rounded-full border-2 border-current border-t-transparent" />
      ) : isSuccess ? (
        <CheckCircle2 className="h-4 w-4 text-success" />
      ) : (
        <XCircle className="h-4 w-4" />
      )}
      <AlertDescription className={isSuccess ? 'text-success' : ''}>
        {status.message}
      </AlertDescription>
    </Alert>
  )
}

function HighlightText({ text, query }: { text: string; query: string }) {
  const segments = useMemo(() => splitHighlightSegments(text, query), [text, query])
  return (
    <>
      {segments.map((segment, index) =>
        segment.matched ? (
          <mark
            key={`${segment.text}-${index}`}
            className="rounded bg-primary/20 px-0.5 text-inherit"
          >
            {segment.text}
          </mark>
        ) : (
          <span key={`${segment.text}-${index}`}>{segment.text}</span>
        ),
      )}
    </>
  )
}

function SectionCard({
  id,
  sectionId,
  icon,
  title,
  desc,
  highlight = false,
  query = '',
  children,
}: {
  id?: string
  sectionId?: SettingsSectionId
  icon: ReactNode
  title: string
  desc?: string
  highlight?: boolean
  query?: string
  children: ReactNode
}) {
  return (
    <section
      id={id}
      data-section-id={sectionId}
      className={cn(
        'scroll-mt-32 rounded-2xl border bg-card p-5 shadow-sm transition-[border-color,box-shadow] duration-300',
        highlight && 'border-primary/70 ring-2 ring-primary/45 shadow-md',
      )}
    >
      <div className="mb-5 flex items-center gap-3">
        <span className="grid h-9 w-9 shrink-0 place-items-center rounded-[10px] bg-accent text-accent-foreground">
          {icon}
        </span>
        <div>
          <h2 className="text-[15px] font-semibold text-foreground">
            <HighlightText text={title} query={query} />
          </h2>
          {desc ? (
            <p className="mt-0.5 text-xs text-muted-foreground">
              <HighlightText text={desc} query={query} />
            </p>
          ) : null}
        </div>
      </div>
      {children}
    </section>
  )
}

function SettingAnchor({
  id,
  highlight = false,
  searchHit = false,
  className,
  children,
}: {
  id: string
  highlight?: boolean
  searchHit?: boolean
  className?: string
  children: ReactNode
}) {
  return (
    <div
      data-setting-id={id}
      className={cn(
        'scroll-mt-32 rounded-xl px-2 py-1.5 transition-[box-shadow,background-color] duration-300',
        searchHit && 'bg-primary/[0.04] ring-1 ring-primary/30',
        highlight && 'bg-primary/[0.07] ring-2 ring-primary/55',
        className,
      )}
    >
      {children}
    </div>
  )
}

function ToggleRow({
  title,
  desc,
  checked,
  onChange,
  disabled = false,
}: {
  title: string
  desc?: string
  checked: boolean
  onChange: (value: boolean) => void
  disabled?: boolean
}) {
  return (
    <div className="flex items-center justify-between gap-4">
      <div>
        <div className="text-[13px] font-semibold text-foreground">{title}</div>
        {desc ? (
          <div className="mt-0.5 max-w-[420px] text-xs leading-relaxed text-muted-foreground">
            {desc}
          </div>
        ) : null}
      </div>
      <Switch
        checked={checked}
        onCheckedChange={onChange}
        disabled={disabled}
        className="no-drag cursor-pointer disabled:cursor-not-allowed"
      />
    </div>
  )
}

function Segmented({
  value,
  onChange,
  options,
}: {
  value: string
  onChange: (value: string) => void
  options: { value: string; label: string }[]
}) {
  return (
    <div className="inline-flex rounded-lg border bg-secondary p-0.5">
      {options.map((option) => (
        <button
          key={option.value}
          type="button"
          onClick={() => onChange(option.value)}
          className={cn(
            'no-drag cursor-pointer rounded-md px-5 py-1.5 text-xs font-semibold transition-colors',
            value === option.value
              ? 'bg-card text-primary shadow-sm'
              : 'text-muted-foreground hover:text-foreground',
          )}
        >
          {option.label}
        </button>
      ))}
    </div>
  )
}

export default function SettingsPage() {
  const { t } = useTranslation()
  const { theme, setTheme, accent, setAccent } = useTheme()
  const { skin: capsuleSkin, setSkin: setCapsuleSkin } = useCapsuleSkin()
  const [config, setConfig] = useState<AppConfig>({
    app: {
      language: 'system',
    },
    asr: {
      lowVolumeMode: true,
      micKeepAlive: true,
      microphoneDeviceId: '',
      microphoneDeviceLabel: '',
      language: 'auto',
    },
    llmRefine: defaultLLMRefineConfig,
    hotkey: {
      pttKey: '',
      toggleSettings: '',
      translateKey: '',
    },
    translation: defaultTranslationConfig,
    mouse: { middleClickPtt: false },
    picker: normalizePickerConfig(),
    inject: normalizeInjectConfig(),
    history: normalizeHistoryConfig(),
  })

  const [originalConfig, setOriginalConfig] = useState<AppConfig | null>(null)
  const [isConfigLoading, setIsConfigLoading] = useState(true)
  const [asrTestStatus, setAsrTestStatus] = useState<TestStatus>(null)
  const [saveStatus, setSaveStatus] = useState<SaveStatus>(null)
  const [logDialogOpen, setLogDialogOpen] = useState(false)
  const [changelogOpen, setChangelogOpen] = useState(false)
  const [customRetentionActive, setCustomRetentionActive] = useState(false)
  const [customRetentionDraft, setCustomRetentionDraft] = useState('')
  const [customRetentionError, setCustomRetentionError] = useState(false)
  const [testingRefine, setTestingRefine] = useState(false)
  const [refineTestStatus, setRefineTestStatus] = useState<TestStatus>(null)
  const [connectingTokenDance, setConnectingTokenDance] = useState(false)
  const [checkingUpdate, setCheckingUpdate] = useState(false)
  const [updateInfo, setUpdateInfo] = useState<UpdateInfo | null>(null)
  const [microphoneDevices, setMicrophoneDevices] = useState<AudioInputDevice[]>([])
  const [loadingMicrophones, setLoadingMicrophones] = useState(false)
  const [microphoneError, setMicrophoneError] = useState<string | null>(null)
  const [linuxIntegrationStatus, setLinuxIntegrationStatus] =
    useState<LinuxIntegrationStatus | null>(null)
  const [linuxIntegrationBusy, setLinuxIntegrationBusy] = useState(false)
  const [linuxIntegrationError, setLinuxIntegrationError] = useState<string | null>(null)
  const hasLoadedConfig = useRef(false)
  const hasLoadedUpdateStatus = useRef(false)
  const latestConfigRef = useRef(config)
  const latestOriginalConfigRef = useRef<AppConfig | null>(null)
  const autoSaveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const isAutoSavingRef = useRef(false)
  const shouldRunAutoSaveAgainRef = useRef(false)
  const flushAutoSaveRef = useRef<() => Promise<void>>(async () => {})
  const microphoneLoadRequestIdRef = useRef(0)
  /**
   * Recently validated LLM connections keyed by fingerprint. Switching providers back
   * and forth within the TTL reuses the cached result instead of re-testing.
   */
  const refineConnectionValidationCacheRef = useRef<RefineConnectionValidationCache>(new Map())
  const refineConnectionTestInFlightRef = useRef(false)
  /** Intent preserved when a connection change forces refine-related features off. */
  const refineFeatureFlagsSnapshotRef = useRef<RefineFeatureFlags | null>(null)

  useEffect(() => {
    latestConfigRef.current = config
  }, [config])

  useEffect(() => {
    latestOriginalConfigRef.current = originalConfig
  }, [originalConfig])

  const refreshLinuxIntegrationStatus = useCallback(async () => {
    if (window.electronAPI.platform !== 'linux') return
    try {
      const status = await window.electronAPI.getLinuxIntegrationStatus()
      setLinuxIntegrationStatus(status)
      setLinuxIntegrationError(status.error ?? null)
    } catch (error) {
      setLinuxIntegrationError(error instanceof Error ? error.message : String(error))
    }
  }, [])

  useEffect(() => {
    if (hasLoadedConfig.current) return
    hasLoadedConfig.current = true

    const loadConfig = async () => {
      try {
        const loadedConfig = await window.electronAPI.getConfig()
        const normalizedConfig = normalizeRendererConfig(loadedConfig)
        refineFeatureFlagsSnapshotRef.current = null
        refineConnectionValidationCacheRef.current.clear()
        setConfig(normalizedConfig)
        setOriginalConfig(normalizedConfig)
        const loadedRetentionDays = normalizeHistoryConfig(normalizedConfig.history).retentionDays
        if (!isHistoryRetentionPreset(loadedRetentionDays)) {
          setCustomRetentionActive(true)
          setCustomRetentionDraft(String(loadedRetentionDays))
        } else {
          setCustomRetentionActive(false)
          setCustomRetentionDraft('')
        }
        setCustomRetentionError(false)
      } catch (error) {
        console.error('Failed to load config:', error)
      } finally {
        setIsConfigLoading(false)
      }
    }

    loadConfig()
  }, [])

  useEffect(() => {
    void refreshLinuxIntegrationStatus()
  }, [refreshLinuxIntegrationStatus])

  useEffect(() => {
    if (window.electronAPI.platform !== 'linux' || isConfigLoading) return
    const timer = setTimeout(() => {
      void refreshLinuxIntegrationStatus()
    }, AUTO_SAVE_DELAY_MS + 500)
    return () => clearTimeout(timer)
  }, [
    config.hotkey.pttKey,
    config.hotkey.toggleSettings,
    config.hotkey.translateKey,
    config.translation.enabled,
    isConfigLoading,
    refreshLinuxIntegrationStatus,
  ])

  const loadMicrophoneDevices = useCallback(async () => {
    const requestId = ++microphoneLoadRequestIdRef.current
    const isLatestRequest = () => microphoneLoadRequestIdRef.current === requestId

    if (!navigator.mediaDevices?.enumerateDevices) {
      if (isLatestRequest()) {
        setMicrophoneDevices([])
        setMicrophoneError(t('settings.microphone.unsupported'))
        setLoadingMicrophones(false)
      }
      return
    }

    setLoadingMicrophones(true)
    setMicrophoneError(null)

    try {
      let devices = await navigator.mediaDevices.enumerateDevices()
      let rawAudioInputs = devices.filter((device) => device.kind === 'audioinput')
      let audioInputs = rawAudioInputs.filter(
        (device) =>
          device.deviceId && device.deviceId !== 'default' && device.deviceId !== 'communications',
      )

      if (
        rawAudioInputs.length > 0 &&
        (audioInputs.length === 0 || audioInputs.every((device) => !device.label))
      ) {
        try {
          const stream = await navigator.mediaDevices.getUserMedia({ audio: true })
          stream.getTracks().forEach((track) => track.stop())
          devices = await navigator.mediaDevices.enumerateDevices()
          rawAudioInputs = devices.filter((device) => device.kind === 'audioinput')
          audioInputs = rawAudioInputs.filter(
            (device) =>
              device.deviceId &&
              device.deviceId !== 'default' &&
              device.deviceId !== 'communications',
          )
        } catch {
          if (isLatestRequest()) {
            setMicrophoneError(t('settings.microphone.permissionHelp'))
          }
        }
      }

      const seenDeviceIds = new Set<string>()
      const nextDevices = audioInputs.reduce<AudioInputDevice[]>((result, device) => {
        if (seenDeviceIds.has(device.deviceId)) return result
        seenDeviceIds.add(device.deviceId)
        result.push({
          deviceId: device.deviceId,
          identityLabel: device.label,
          label:
            device.label ||
            t('settings.microphone.deviceFallback', {
              index: result.length + 1,
            }),
        })
        return result
      }, [])

      if (isLatestRequest()) {
        setMicrophoneDevices(nextDevices)
      }
    } catch (error) {
      console.error('Failed to enumerate microphone devices:', error)
      if (isLatestRequest()) {
        setMicrophoneDevices([])
        setMicrophoneError(t('settings.microphone.detectFailed'))
      }
    } finally {
      if (isLatestRequest()) {
        setLoadingMicrophones(false)
      }
    }
  }, [t])

  useEffect(() => {
    if (isConfigLoading) return

    const deviceIdentities = microphoneDevices.map((device) => ({
      deviceId: device.deviceId,
      label: device.identityLabel,
    }))
    const migratedDevice = resolveMicrophoneDeviceMigration(
      config.asr.microphoneDeviceId ?? '',
      config.asr.microphoneDeviceLabel ?? '',
      deviceIdentities,
    )
    if (!migratedDevice) return

    setConfig((prev) => {
      const latestMigration = resolveMicrophoneDeviceMigration(
        prev.asr.microphoneDeviceId ?? '',
        prev.asr.microphoneDeviceLabel ?? '',
        deviceIdentities,
      )
      if (latestMigration?.deviceId !== migratedDevice.deviceId) return prev

      return {
        ...prev,
        asr: {
          ...prev.asr,
          microphoneDeviceId: latestMigration.deviceId,
          microphoneDeviceLabel: latestMigration.label,
        },
      }
    })
  }, [
    config.asr.microphoneDeviceId,
    config.asr.microphoneDeviceLabel,
    isConfigLoading,
    microphoneDevices,
  ])

  useEffect(() => {
    void loadMicrophoneDevices()

    const mediaDevices = navigator.mediaDevices
    if (!mediaDevices?.addEventListener) return

    const handleDeviceChange = () => {
      void loadMicrophoneDevices()
    }

    mediaDevices.addEventListener('devicechange', handleDeviceChange)
    return () => {
      mediaDevices.removeEventListener('devicechange', handleDeviceChange)
      microphoneLoadRequestIdRef.current += 1
    }
  }, [loadMicrophoneDevices])

  const clearAutoSaveTimer = () => {
    if (autoSaveTimerRef.current) {
      clearTimeout(autoSaveTimerRef.current)
      autoSaveTimerRef.current = null
    }
  }

  const handleAppLanguageChange = (value: string) => {
    const setting = value as LanguageSetting
    setConfig((prev) => ({
      ...prev,
      app: {
        ...prev.app,
        language: setting,
      },
    }))
    setSaveStatus({ state: 'saving', message: t('settings.autoSave.saving') })
    void window.electronAPI
      .setConfig({ app: { language: setting } })
      .then(() => {
        // 持久化成功才推进基线；失败时保持 dirty，自动保存 / 卸载 flush 才能重试
        setOriginalConfig((prev) =>
          prev
            ? {
                ...prev,
                app: {
                  ...prev.app,
                  language: setting,
                },
              }
            : prev,
        )
        setSaveStatus({ state: 'success', message: t('settings.autoSave.saved') })
      })
      .catch((error) => {
        console.error('Failed to persist app language:', error)
        const errorMessage = error instanceof Error ? error.message : t('common.unknownError')
        setSaveStatus({
          state: 'error',
          message: t('settings.autoSave.error', { message: errorMessage }),
        })
      })
  }

  const getHotkeyErrorMessage = (hotkey: AppConfig['hotkey']): string | null => {
    const pttValidation = validateHotkey(hotkey.pttKey, { allowModifierOnly: true })
    const settingsValidation = validateHotkey(hotkey.toggleSettings, { allowModifierOnly: false })
    const translateValidation = validateHotkey(hotkey.translateKey, { allowModifierOnly: false })

    if (!pttValidation.valid || !settingsValidation.valid || !translateValidation.valid) {
      return t('settings.result.hotkeyInvalid')
    }

    const keys = [hotkey.pttKey, hotkey.toggleSettings, hotkey.translateKey]
    if (new Set(keys).size !== keys.length) {
      return t('settings.result.hotkeyInvalid')
    }

    return null
  }

  const getRefineErrorMessage = (refineConfig: LLMRefineConfig): string | null => {
    if (
      (refineConfig.enabled || refineConfig.translateOutput) &&
      !isRefineConfigComplete(refineConfig)
    ) {
      return t('settings.result.refineConfigRequired')
    }
    return null
  }

  const flushAutoSave = async () => {
    clearAutoSaveTimer()

    if (isAutoSavingRef.current) {
      shouldRunAutoSaveAgainRef.current = true
      return
    }

    const currentConfig = latestConfigRef.current
    const currentOriginalConfig = latestOriginalConfigRef.current

    if (!currentOriginalConfig) return

    const normalizedRefineConfig = normalizeLLMRefineConfig(currentConfig.llmRefine)
    const appDirty = isAppPreferencesDirty(currentConfig.app, currentOriginalConfig.app)
    const asrDirty = isAsrConfigDirty(currentConfig.asr, currentOriginalConfig.asr)
    const refineDirty = isLlmRefineDirty(normalizedRefineConfig, currentOriginalConfig.llmRefine)
    const hotkeyDirty = isHotkeyConfigDirty(currentConfig.hotkey, currentOriginalConfig.hotkey)
    const translationDirty = isTranslationConfigDirty(
      currentConfig.translation,
      currentOriginalConfig.translation,
    )
    const mouseDirty = isMouseConfigDirty(currentConfig.mouse, currentOriginalConfig.mouse)
    const pickerDirty = isPickerConfigDirty(currentConfig.picker, currentOriginalConfig.picker)
    const injectDirty = isInjectConfigDirty(currentConfig.inject, currentOriginalConfig.inject)
    const historyDirty = isHistoryConfigDirty(currentConfig.history, currentOriginalConfig.history)
    const refineError = refineDirty ? getRefineErrorMessage(normalizedRefineConfig) : null
    const hotkeyError = hotkeyDirty ? getHotkeyErrorMessage(currentConfig.hotkey) : null

    const patch: Partial<AppConfig> = {}

    if (appDirty) {
      patch.app = {
        language: currentConfig.app.language,
        autoLaunch: currentConfig.app.autoLaunch ?? false,
      }
    }

    if (asrDirty) {
      // Send the complete ASR object (original fields + edits) so the Rust merge cannot fall back
      // to defaults for fields the renderer does not include, and stored-masked keys survive.
      patch.asr = { ...currentOriginalConfig.asr, ...currentConfig.asr }
    }

    if (refineDirty && !refineError) {
      patch.llmRefine = { ...currentOriginalConfig.llmRefine, ...normalizedRefineConfig }
    }

    if (hotkeyDirty && !hotkeyError) {
      patch.hotkey = currentConfig.hotkey
    }

    if (translationDirty) {
      patch.translation = currentConfig.translation
    }

    if (mouseDirty) {
      patch.mouse = { middleClickPtt: currentConfig.mouse?.middleClickPtt ?? false }
    }

    if (pickerDirty) {
      patch.picker = normalizePickerConfig(currentConfig.picker)
    }

    if (injectDirty) {
      patch.inject = normalizeInjectConfig(currentConfig.inject)
    }

    if (historyDirty) {
      patch.history = normalizeHistoryConfig(currentConfig.history)
    }

    const invalidMessage = hotkeyError ?? refineError

    if (Object.keys(patch).length === 0) {
      if (invalidMessage) {
        setSaveStatus({ state: 'invalid', message: invalidMessage })
      }
      return
    }

    isAutoSavingRef.current = true
    shouldRunAutoSaveAgainRef.current = false
    setSaveStatus({ state: 'saving', message: t('settings.autoSave.saving') })

    try {
      // set_config 返回持久化（脱敏）后的完整配置；rebind 失败时 hotkey 已在主进程
      // 回滚并通过 hotkeyRolledBack 标记，渲染层必须据此同步，避免脏值反复重发。
      const saveResult = await window.electronAPI.setConfig(patch)
      try {
        // Re-read from the main process so newly entered secrets immediately become placeholders
        // and legacy-encryption status reflects the persisted state.
        const persistedConfig = normalizeRendererConfig(await window.electronAPI.getConfig())
        latestOriginalConfigRef.current = persistedConfig
        setOriginalConfig(persistedConfig)
        setConfig((current) => {
          let next = applyPersistedSecretState(current, patch, persistedConfig)
          next = applyPersistedHotkeyState(
            next,
            patch,
            saveResult.config,
            saveResult.hotkeyRolledBack,
          )
          latestConfigRef.current = next
          return next
        })
      } catch (reloadError) {
        // The save already succeeded. Keep the previous behavior as a fallback and let a later
        // settings load obtain the masked values rather than reporting a false save failure.
        console.error('Failed to refresh masked config after save:', reloadError)
        setOriginalConfig((prev) => {
          if (!prev) return prev
          // 快捷键以 set_config 的持久化结果为准（rebind 失败时是回滚后的值）
          const merged = {
            ...mergeConfigPatch(prev, patch),
            hotkey: { ...saveResult.config.hotkey },
          }
          latestOriginalConfigRef.current = merged
          return merged
        })
        setConfig((current) => {
          const next = applyPersistedHotkeyState(
            current,
            patch,
            saveResult.config,
            saveResult.hotkeyRolledBack,
          )
          latestConfigRef.current = next
          return next
        })
      }

      if (invalidMessage) {
        setSaveStatus({ state: 'invalid', message: invalidMessage })
      } else {
        setSaveStatus({ state: 'success', message: t('settings.autoSave.saved') })
      }
    } catch (error) {
      const errorMessage = error instanceof Error ? error.message : t('common.unknownError')
      setSaveStatus({
        state: 'error',
        message: t('settings.autoSave.error', { message: errorMessage }),
      })
    } finally {
      isAutoSavingRef.current = false
      if (shouldRunAutoSaveAgainRef.current) {
        shouldRunAutoSaveAgainRef.current = false
        void flushAutoSave()
      }
    }
  }

  flushAutoSaveRef.current = flushAutoSave

  useEffect(() => {
    if (isConfigLoading || !originalConfig) return

    const normalizedRefineConfig = normalizeLLMRefineConfig(config.llmRefine)
    const hasPendingChanges =
      isAppPreferencesDirty(config.app, originalConfig.app) ||
      isAsrConfigDirty(config.asr, originalConfig.asr) ||
      isLlmRefineDirty(normalizedRefineConfig, originalConfig.llmRefine) ||
      isHotkeyConfigDirty(config.hotkey, originalConfig.hotkey) ||
      isTranslationConfigDirty(config.translation, originalConfig.translation) ||
      isMouseConfigDirty(config.mouse, originalConfig.mouse) ||
      isPickerConfigDirty(config.picker, originalConfig.picker) ||
      isInjectConfigDirty(config.inject, originalConfig.inject) ||
      isHistoryConfigDirty(config.history, originalConfig.history)

    if (!hasPendingChanges) return

    clearAutoSaveTimer()
    autoSaveTimerRef.current = setTimeout(() => {
      void flushAutoSaveRef.current()
    }, AUTO_SAVE_DELAY_MS)

    return () => {
      clearAutoSaveTimer()
    }
  }, [config, originalConfig, isConfigLoading])

  const disableRefineDependentFeatures = () => {
    setConfig((prev) => {
      const normalizedRefineConfig = normalizeLLMRefineConfig(prev.llmRefine)
      if (
        !normalizedRefineConfig.enabled &&
        !normalizedRefineConfig.translateOutput &&
        !prev.translation.enabled
      ) {
        return prev
      }

      const next = {
        ...prev,
        llmRefine: {
          ...prev.llmRefine,
          enabled: false,
          translateOutput: false,
        },
        translation: {
          ...prev.translation,
          enabled: false,
        },
      }
      latestConfigRef.current = next
      return next
    })
  }

  const clearRefineFeatureFlagsSnapshot = () => {
    refineFeatureFlagsSnapshotRef.current = null
  }

  const verifyRefineConnection = async (forFeatureEnable: boolean): Promise<boolean> => {
    if (refineConnectionTestInFlightRef.current) return false

    const normalizedRefineConfig = normalizeLLMRefineConfig(latestConfigRef.current.llmRefine)

    if (!isRefineConfigComplete(normalizedRefineConfig)) {
      invalidateRefineConnection(
        refineConnectionValidationCacheRef.current,
        getRefineConnectionFingerprint(normalizedRefineConfig),
      )
      const message = t(
        forFeatureEnable
          ? 'settings.result.refineConfigBeforeEnable'
          : 'settings.result.refineConfigRequired',
      )
      setRefineTestStatus({ type: 'error', message })
      disableRefineDependentFeatures()
      if (forFeatureEnable) {
        toast.warning(message)
      }
      return false
    }

    const connectionFingerprint = getRefineConnectionFingerprint(normalizedRefineConfig)

    if (
      forFeatureEnable &&
      isRefineConnectionCacheFresh(
        refineConnectionValidationCacheRef.current,
        connectionFingerprint,
        Date.now(),
      )
    ) {
      return true
    }

    refineConnectionTestInFlightRef.current = true
    setTestingRefine(true)
    setRefineTestStatus(null)
    try {
      const result = await window.electronAPI.testRefineConnection(normalizedRefineConfig)
      const testedConnection = resolveLLMConnection(normalizedRefineConfig)
      const currentConnection = resolveLLMConnection(
        normalizeLLMRefineConfig(latestConfigRef.current.llmRefine),
      )
      const connectionChanged =
        testedConnection.provider !== currentConnection.provider ||
        testedConnection.endpoint !== currentConnection.endpoint ||
        testedConnection.model !== currentConnection.model ||
        (currentConnection.apiKey !== STORED_SECRET_PLACEHOLDER &&
          testedConnection.apiKey !== currentConnection.apiKey)

      // Record the outcome for the connection that was actually tested, even if the
      // user switched to another connection while the request was in flight.
      if (result.ok) {
        markRefineConnectionValidated(
          refineConnectionValidationCacheRef.current,
          connectionFingerprint,
          Date.now(),
        )
      } else {
        invalidateRefineConnection(
          refineConnectionValidationCacheRef.current,
          connectionFingerprint,
        )
      }

      if (connectionChanged) return false

      if (result.ok) {
        setRefineTestStatus({
          type: 'success',
          message: t('settings.result.refineConnectionSuccess'),
        })
        return true
      } else if (result.message) {
        setRefineTestStatus({
          type: 'error',
          message: t('settings.result.refineTestFailed', { message: result.message }),
        })
      } else {
        setRefineTestStatus({
          type: 'error',
          message: t('settings.result.refineConnectionFailed'),
        })
      }
      disableRefineDependentFeatures()
      if (forFeatureEnable) {
        toast.error(t('settings.result.refineConnectionBeforeEnableFailed'), {
          description: result.message,
        })
      }
      return false
    } catch (error) {
      invalidateRefineConnection(refineConnectionValidationCacheRef.current, connectionFingerprint)
      const errorMessage = error instanceof Error ? error.message : t('common.unknownError')
      setRefineTestStatus({
        type: 'error',
        message: t('settings.result.refineTestFailed', { message: errorMessage }),
      })
      disableRefineDependentFeatures()
      if (forFeatureEnable) {
        toast.error(t('settings.result.refineConnectionBeforeEnableFailed'), {
          description: errorMessage,
        })
      }
      return false
    } finally {
      refineConnectionTestInFlightRef.current = false
      setTestingRefine(false)
    }
  }

  const handleTestRefineConnection = () => {
    void verifyRefineConnection(false)
  }

  const handleRefineEnabledChange = async (checked: boolean) => {
    if (!checked) {
      clearRefineFeatureFlagsSnapshot()
      setConfig((prev) => ({
        ...prev,
        llmRefine: { ...prev.llmRefine, enabled: false },
      }))
      return
    }

    if (!(await verifyRefineConnection(true))) return
    clearRefineFeatureFlagsSnapshot()
    setConfig((prev) => ({
      ...prev,
      llmRefine: { ...prev.llmRefine, enabled: true },
    }))
  }

  const handleTranslationEnabledChange = async (checked: boolean) => {
    if (!checked) {
      clearRefineFeatureFlagsSnapshot()
      setConfig((prev) => ({
        ...prev,
        translation: { ...prev.translation, enabled: false },
      }))
      return
    }

    if (!(await verifyRefineConnection(true))) return
    clearRefineFeatureFlagsSnapshot()
    setConfig((prev) => ({
      ...prev,
      translation: { ...prev.translation, enabled: true },
    }))
  }

  const handleTranslateOutputChange = async (checked: boolean) => {
    if (!checked) {
      clearRefineFeatureFlagsSnapshot()
      setConfig((prev) => ({
        ...prev,
        llmRefine: { ...prev.llmRefine, translateOutput: false },
      }))
      return
    }

    if (!(await verifyRefineConnection(true))) return
    clearRefineFeatureFlagsSnapshot()
    setConfig((prev) => ({
      ...prev,
      llmRefine: { ...prev.llmRefine, translateOutput: true },
    }))
  }

  const [userGlossaryDraft, setUserGlossaryDraft] = useState('')

  useEffect(() => {
    if (isConfigLoading) return
    setUserGlossaryDraft(normalizedLLMRefineConfig.userGlossary.join('\n'))
    // 只在配置加载完成后同步一次草稿，避免打字被归一化回写打断。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isConfigLoading])

  const handleFillerCleanupChange = (value: FillerCleanupMode) => {
    setConfig((prev) => ({
      ...prev,
      llmRefine: normalizeLLMRefineConfig({
        ...prev.llmRefine,
        fillerCleanup: normalizeFillerCleanup(value),
      }),
    }))
  }

  const handleUserGlossaryChange = (raw: string) => {
    setUserGlossaryDraft(raw)
    setConfig((prev) => ({
      ...prev,
      llmRefine: normalizeLLMRefineConfig({
        ...prev.llmRefine,
        userGlossary: normalizeUserGlossary(raw.split('\n')),
      }),
    }))
  }

  // ---- 风格预设（3.1）--------------------------------------------------
  const [refineStyleCustomDraft, setRefineStyleCustomDraft] = useState('')

  useEffect(() => {
    if (isConfigLoading) return
    setRefineStyleCustomDraft(normalizedLLMRefineConfig.refineStyleCustom)
    // 只在配置加载完成后同步一次草稿，避免打字被归一化回写打断。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isConfigLoading])

  const handleRefineStyleChange = (value: RefineStyle) => {
    setConfig((prev) => ({
      ...prev,
      llmRefine: normalizeLLMRefineConfig({
        ...prev.llmRefine,
        refineStyle: normalizeRefineStyle(value),
      }),
    }))
  }

  const handleRefineStyleCustomChange = (raw: string) => {
    setRefineStyleCustomDraft(raw)
    setConfig((prev) => ({
      ...prev,
      llmRefine: normalizeLLMRefineConfig({
        ...prev.llmRefine,
        refineStyleCustom: normalizeRefineStyleCustom(raw),
      }),
    }))
  }

  // ---- 自定义热词表（3.2）----------------------------------------------
  const [hotwordsDraft, setHotwordsDraft] = useState('')

  useEffect(() => {
    if (isConfigLoading) return
    setHotwordsDraft((config.asr.hotwords ?? []).join('\n'))
    // 只在配置加载完成后同步一次草稿，避免打字被归一化回写打断。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isConfigLoading])

  const handleHotwordsChange = (raw: string) => {
    setHotwordsDraft(raw)
    setConfig((prev) => ({
      ...prev,
      asr: {
        ...prev.asr,
        hotwords: normalizeUserGlossary(raw.split('\n')),
      },
    }))
  }

  // ---- 快速插入面板（鼠标侧键）-------------------------------------------
  const [userSnippetsDraft, setUserSnippetsDraft] = useState('')
  const [clipboardKeywordsDraft, setClipboardKeywordsDraft] = useState('')
  const [snippetCandidates, setSnippetCandidates] = useState<string[]>([])
  const [clearingClipboard, setClearingClipboard] = useState(false)

  useEffect(() => {
    if (isConfigLoading) return
    setUserSnippetsDraft((config.picker?.userSnippets ?? []).join('\n'))
    setClipboardKeywordsDraft((config.picker?.clipboardCustomKeywords ?? []).join('\n'))
    // 只在配置加载完成后同步一次草稿，避免打字被归一化回写打断。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isConfigLoading])

  // 「从历史学到的候选」：设置页打开时拉一次（learnSnippets 开着才有内容）。
  useEffect(() => {
    if (isConfigLoading || window.electronAPI.platform !== 'win32') return
    void window.electronAPI
      .getSnippetCandidates()
      .then(setSnippetCandidates)
      .catch(() => setSnippetCandidates([]))
  }, [isConfigLoading])

  const handlePickerChange = (patch: Partial<PickerConfig>) => {
    setConfig((prev) => ({
      ...prev,
      picker: normalizePickerConfig({ ...prev.picker, ...patch }),
    }))
  }

  const handleUserSnippetsChange = (raw: string, commit = true) => {
    setUserSnippetsDraft(raw)
    if (commit) {
      handlePickerChange({
        userSnippets: normalizeUserGlossary(raw.split(/\r?\n/), MAX_SNIPPET_LENGTH),
      })
    }
  }

  const handleClipboardKeywordsChange = (raw: string, commit = true) => {
    setClipboardKeywordsDraft(raw)
    if (commit) {
      handlePickerChange({
        clipboardCustomKeywords: normalizeClipboardCustomKeywords(raw.split(/\r?\n/)),
      })
    }
  }

  const handleConfirmCandidate = (candidate: string) => {
    // 先冲刷未保存的草稿编辑：Rust 的确认是「往持久化列表追加」，返回值
    // 整体回写草稿——不先存的话，正在输入的草稿会被旧持久化列表覆盖。
    void (async () => {
      await flushAutoSaveRef.current()
      try {
        const updated = await window.electronAPI.confirmSnippetCandidate(candidate)
        setSnippetCandidates((prev) => prev.filter((item) => item !== candidate))
        setUserSnippetsDraft(updated.join('\n'))
        setConfig((prev) => ({
          ...prev,
          picker: normalizePickerConfig({ ...prev.picker, userSnippets: updated }),
        }))
      } catch (error) {
        toast.error(typeof error === 'string' ? error : t('settings.picker.candidateAddFailed'))
      }
    })()
  }

  const handleClearClipboard = () => {
    setClearingClipboard(true)
    void window.electronAPI
      .clearClipboardHistory()
      .then(() => toast.success(t('settings.picker.clipboardCleared')))
      .catch(() => toast.error(t('settings.picker.clipboardClearFailed')))
      .finally(() => setClearingClipboard(false))
  }

  const handleMicrophoneChange = (value: string) => {
    if (value === NO_MICROPHONE_SELECT_VALUE) return

    if (value === MICROPHONE_INPUT.SYSTEM_DEFAULT_ID) {
      setConfig((prev) => ({
        ...prev,
        asr: {
          ...prev.asr,
          microphoneDeviceId: '',
          microphoneDeviceLabel: '',
        },
      }))
      return
    }

    const device = microphoneDevices.find((item) => item.deviceId === value)
    setConfig((prev) => ({
      ...prev,
      asr: {
        ...prev.asr,
        microphoneDeviceId: value,
        microphoneDeviceLabel: device?.label ?? prev.asr.microphoneDeviceLabel ?? '',
      },
    }))
  }

  const handleLLMProviderChange = (value: string) => {
    const provider = value as LLMProvider

    const prev = latestConfigRef.current
    const nextRefine = normalizeLLMRefineConfig({
      ...prev.llmRefine,
      provider,
    })
    const result = reconcileRefineFeaturesAfterConnectionChange(
      prev,
      nextRefine,
      refineFeatureFlagsSnapshotRef.current,
    )
    refineFeatureFlagsSnapshotRef.current = result.snapshot
    latestConfigRef.current = result.config
    setConfig(result.config)

    if (result.shouldReverifyConnection) {
      void verifyRefineConnection(true).then((ok) => {
        if (!ok) {
          clearRefineFeatureFlagsSnapshot()
        }
      })
    }
  }

  const handleOpenAIApiKeyChange = (value: string) => {
    disableRefineDependentFeatures()
    setConfig((prev) => ({
      ...prev,
      llmRefine: normalizeLLMRefineConfig({
        ...prev.llmRefine,
        openai: {
          ...prev.llmRefine.openai,
          apiKey: value,
        },
      }),
    }))
  }

  const handleOpenAIModelChange = (value: string) => {
    if (value !== LLM_PROVIDERS.DEFAULT_OPENAI_MODEL) return

    disableRefineDependentFeatures()
    setConfig((prev) => ({
      ...prev,
      llmRefine: normalizeLLMRefineConfig({
        ...prev.llmRefine,
        openai: {
          ...prev.llmRefine.openai,
          model: value,
        },
      }),
    }))
  }

  const handleDeepSeekApiKeyChange = (value: string) => {
    disableRefineDependentFeatures()
    setConfig((prev) => ({
      ...prev,
      llmRefine: normalizeLLMRefineConfig({
        ...prev.llmRefine,
        deepseek: {
          ...prev.llmRefine.deepseek,
          apiKey: value,
        },
      }),
    }))
  }

  const handleDeepSeekModelChange = (value: string) => {
    const model = LLM_PROVIDERS.DEEPSEEK_MODELS.find((option) => option === value)
    if (!model) return

    disableRefineDependentFeatures()
    setConfig((prev) => ({
      ...prev,
      llmRefine: normalizeLLMRefineConfig({
        ...prev.llmRefine,
        deepseek: {
          ...prev.llmRefine.deepseek,
          model,
        },
      }),
    }))
  }

  const handleOpenRouterApiKeyChange = (value: string) => {
    disableRefineDependentFeatures()
    setConfig((prev) => ({
      ...prev,
      llmRefine: normalizeLLMRefineConfig({
        ...prev.llmRefine,
        openrouter: {
          ...prev.llmRefine.openrouter,
          apiKey: value,
        },
      }),
    }))
  }

  const handleOpenRouterModelChange = (value: string) => {
    const model = LLM_PROVIDERS.OPENROUTER_MODELS.find((option) => option.id === value)?.id
    if (!model) return

    disableRefineDependentFeatures()
    setConfig((prev) => ({
      ...prev,
      llmRefine: normalizeLLMRefineConfig({
        ...prev.llmRefine,
        openrouter: {
          ...prev.llmRefine.openrouter,
          model,
        },
      }),
    }))
  }

  const handleTokenDanceApiKeyChange = (value: string) => {
    disableRefineDependentFeatures()
    setConfig((prev) => ({
      ...prev,
      llmRefine: normalizeLLMRefineConfig({
        ...prev.llmRefine,
        tokendance: {
          ...prev.llmRefine.tokendance,
          apiKey: value,
        },
      }),
    }))
  }

  const handleTokenDanceModelChange = (value: string) => {
    const model = LLM_PROVIDERS.TOKENDANCE_MODELS.find((option) => option.id === value)?.id
    if (!model) return

    disableRefineDependentFeatures()
    setConfig((prev) => ({
      ...prev,
      llmRefine: normalizeLLMRefineConfig({
        ...prev.llmRefine,
        tokendance: {
          ...prev.llmRefine.tokendance,
          model,
        },
      }),
    }))
  }

  const handleTokenDanceConnect = async () => {
    if (connectingTokenDance) return

    setConnectingTokenDance(true)
    setRefineTestStatus(null)
    try {
      // Persist pending edits first so the reload below reflects the latest settings.
      await flushAutoSaveRef.current()

      const result = await window.electronAPI.connectTokenDance()
      if (!result.ok) {
        setRefineTestStatus({
          type: 'error',
          message: t('settings.tokenDanceConnectFailed', {
            message: result.message ?? t('common.unknownError'),
          }),
        })
        return
      }

      // The main process stored the authorized key; reload so it shows as the placeholder.
      const persistedConfig = normalizeRendererConfig(await window.electronAPI.getConfig())
      latestOriginalConfigRef.current = persistedConfig
      setOriginalConfig(persistedConfig)
      setConfig((current) => {
        const next = { ...current, llmRefine: persistedConfig.llmRefine }
        latestConfigRef.current = next
        return next
      })

      // The stored key changed behind the same masked placeholder, so any cached
      // validation for this connection fingerprint belongs to the previous key.
      invalidateRefineConnection(
        refineConnectionValidationCacheRef.current,
        getRefineConnectionFingerprint(normalizeLLMRefineConfig(persistedConfig.llmRefine)),
      )

      setRefineTestStatus({
        type: 'success',
        message: t('settings.tokenDanceConnectSuccess'),
      })
    } catch (error) {
      const errorMessage = error instanceof Error ? error.message : t('common.unknownError')
      setRefineTestStatus({
        type: 'error',
        message: t('settings.tokenDanceConnectFailed', { message: errorMessage }),
      })
    } finally {
      setConnectingTokenDance(false)
    }
  }

  const handleCustomConfigChange = (key: 'endpoint' | 'model' | 'apiKey', value: string) => {
    disableRefineDependentFeatures()
    setConfig((prev) => ({
      ...prev,
      llmRefine: {
        ...prev.llmRefine,
        custom: {
          ...prev.llmRefine.custom,
          [key]: value,
        },
      },
    }))
  }

  const handleMimoConfigChange = (key: 'endpoint' | 'model' | 'apiKey', value: string) => {
    disableRefineDependentFeatures()
    setConfig((prev) => ({
      ...prev,
      llmRefine: {
        ...prev.llmRefine,
        mimo: {
          model: prev.llmRefine.mimo?.model ?? 'mimo-v2.5',
          apiKey: prev.llmRefine.mimo?.apiKey ?? '',
          endpoint: prev.llmRefine.mimo?.endpoint ?? 'https://api.xiaomimimo.com/v1',
          [key]: value,
        },
      },
    }))
  }

  const handleCustomEndpointBlur = () => {
    setConfig((prev) => ({
      ...prev,
      llmRefine: normalizeLLMRefineConfig({
        ...prev.llmRefine,
        custom: {
          ...prev.llmRefine.custom,
          endpoint: normalizeRefineBaseUrl(prev.llmRefine.custom.endpoint),
        },
      }),
    }))
  }

  const handleInstallLinuxIntegration = async () => {
    const hotkeyError = getHotkeyErrorMessage(config.hotkey)
    if (hotkeyError) {
      setLinuxIntegrationError(hotkeyError)
      return
    }

    setLinuxIntegrationBusy(true)
    setLinuxIntegrationError(null)
    try {
      clearAutoSaveTimer()
      const saveResult = await window.electronAPI.setConfig({
        hotkey: config.hotkey,
        translation: config.translation,
      })
      // 快捷键以持久化结果为准（rebind 失败时已回滚），保持 dirty 判定与实际生效值一致
      setOriginalConfig((current) => {
        if (!current) return current
        const next = {
          ...current,
          hotkey: { ...saveResult.config.hotkey },
          translation: config.translation,
        }
        latestOriginalConfigRef.current = next
        return next
      })
      setConfig((current) => {
        const next = applyPersistedHotkeyState(
          current,
          { hotkey: config.hotkey },
          saveResult.config,
          saveResult.hotkeyRolledBack,
        )
        latestConfigRef.current = next
        return next
      })
      const status = await window.electronAPI.installLinuxIntegration()
      setLinuxIntegrationStatus(status)
      setSaveStatus({ state: 'success', message: t('settings.autoSave.saved') })
      toast.success(t('settings.linuxIntegration.installSuccess'))
    } catch (error) {
      setLinuxIntegrationError(error instanceof Error ? error.message : String(error))
    } finally {
      setLinuxIntegrationBusy(false)
    }
  }

  const handleRemoveLinuxIntegration = async () => {
    setLinuxIntegrationBusy(true)
    setLinuxIntegrationError(null)
    try {
      const status = await window.electronAPI.removeLinuxIntegration()
      setLinuxIntegrationStatus(status)
      toast.success(t('settings.linuxIntegration.removeSuccess'))
    } catch (error) {
      setLinuxIntegrationError(error instanceof Error ? error.message : String(error))
    } finally {
      setLinuxIntegrationBusy(false)
    }
  }

  const selectedMicrophoneDeviceId = config.asr.microphoneDeviceId?.trim() ?? ''
  const selectedMicrophoneValue = selectedMicrophoneDeviceId || MICROPHONE_INPUT.SYSTEM_DEFAULT_ID
  const selectedMicrophone = microphoneDevices.find(
    (device) => device.deviceId === selectedMicrophoneDeviceId,
  )
  const selectedMicrophoneUnavailable = Boolean(selectedMicrophoneDeviceId && !selectedMicrophone)
  const selectedMicrophoneLabel =
    config.asr.microphoneDeviceLabel?.trim() || t('settings.microphone.unknownDevice')
  const normalizedLLMRefineConfig = normalizeLLMRefineConfig(config.llmRefine)
  const activeLLMConnection = resolveLLMConnection(normalizedLLMRefineConfig)
  const currentLLMProvider = normalizedLLMRefineConfig.provider
  const isCustomLLMProvider = currentLLMProvider === 'custom-compatible'
  const builtInDeepSeekModels: string[] = [...LLM_PROVIDERS.DEEPSEEK_MODELS]
  const llmProviderOptions = [
    { value: 'mimo', label: 'MiMo' },
    { value: 'deepseek', label: 'DeepSeek' },
    { value: 'tokendance', label: 'TokenDance' },
    { value: 'openai', label: 'OpenAI' },
    { value: 'openrouter', label: 'OpenRouter' },
    ...(isCustomLLMProvider
      ? [{ value: 'custom-compatible', label: t('settings.llmProviderCustom') }]
      : []),
  ]
  const llmRefineEnabled = normalizedLLMRefineConfig.enabled
  const translateOutput = normalizedLLMRefineConfig.translateOutput
  const canTestRefine = isRefineConfigComplete(normalizedLLMRefineConfig)
  const hotkeyValidationMessage =
    originalConfig && isHotkeyConfigDirty(config.hotkey, originalConfig.hotkey)
      ? getHotkeyErrorMessage(config.hotkey)
      : null
  const refineValidationMessage =
    originalConfig && isLlmRefineDirty(normalizedLLMRefineConfig, originalConfig.llmRefine)
      ? getRefineErrorMessage(normalizedLLMRefineConfig)
      : null

  useEffect(() => {
    setAsrTestStatus(null)
  }, [config.asr])

  useEffect(() => {
    setRefineTestStatus(null)
  }, [config.llmRefine])

  useEffect(() => {
    if (
      isConfigLoading ||
      canTestRefine ||
      (!llmRefineEnabled && !translateOutput && !config.translation.enabled)
    ) {
      return
    }

    setConfig((prev) => {
      const result = reconcileRefineFeaturesAfterConnectionChange(
        prev,
        prev.llmRefine,
        refineFeatureFlagsSnapshotRef.current,
      )
      refineFeatureFlagsSnapshotRef.current = result.snapshot
      latestConfigRef.current = result.config
      return result.config
    })
  }, [
    canTestRefine,
    config.translation.enabled,
    isConfigLoading,
    llmRefineEnabled,
    translateOutput,
  ])

  useEffect(() => {
    return () => {
      clearAutoSaveTimer()
      if (!isConfigLoading && latestOriginalConfigRef.current) {
        const currentConfig = latestConfigRef.current
        const currentOriginalConfig = latestOriginalConfigRef.current
        const normalizedRefineConfig = normalizeLLMRefineConfig(currentConfig.llmRefine)
        const hasPendingChanges =
          isAppPreferencesDirty(currentConfig.app, currentOriginalConfig.app) ||
          isAsrConfigDirty(currentConfig.asr, currentOriginalConfig.asr) ||
          isLlmRefineDirty(normalizedRefineConfig, currentOriginalConfig.llmRefine) ||
          isHotkeyConfigDirty(currentConfig.hotkey, currentOriginalConfig.hotkey) ||
          isTranslationConfigDirty(currentConfig.translation, currentOriginalConfig.translation) ||
          isMouseConfigDirty(currentConfig.mouse, currentOriginalConfig.mouse) ||
          isPickerConfigDirty(currentConfig.picker, currentOriginalConfig.picker) ||
          isInjectConfigDirty(currentConfig.inject, currentOriginalConfig.inject)

        if (hasPendingChanges) {
          void flushAutoSaveRef.current()
        }
      }
    }
  }, [isConfigLoading])

  useEffect(() => {
    if (hasLoadedUpdateStatus.current) return
    hasLoadedUpdateStatus.current = true

    const loadUpdateStatus = async () => {
      try {
        const info = await window.electronAPI.getUpdateStatus()
        if (info) {
          setUpdateInfo(info)
        }
      } catch (error) {
        console.error('Failed to load update status:', error)
      }
    }

    loadUpdateStatus()
  }, [])

  const handleCheckUpdate = async () => {
    setCheckingUpdate(true)
    setUpdateInfo(null)
    try {
      const info = await window.electronAPI.checkForUpdates()
      setUpdateInfo(info)
    } catch (error) {
      console.error('Update check failed:', error)
      setUpdateInfo({
        hasUpdate: false,
        latestVersion: '',
        releaseUrl: '',
        releaseNotes: '',
        error: 'failed',
      })
    } finally {
      setCheckingUpdate(false)
    }
  }

  const handleOpenRelease = () => {
    if (updateInfo?.releaseUrl) {
      window.electronAPI.openExternal(updateInfo.releaseUrl)
    }
  }

  // Cloud ASR readiness mirrors the credential fallback chain the Rust side
  // uses (`cloud_asr_credentials`).
  const asrHealthReady = Boolean(
    (config.asr.cloudApiKey ?? '').trim() ||
    config.llmRefine.mimo.apiKey.trim() ||
    config.llmRefine.apiKey.trim(),
  )
  const asrHealthStatus = asrHealthReady
    ? t('settings.health.asrCloudReady')
    : t('settings.health.asrCloudMissing')

  const cloudPreset = config.asr.cloudPreset || 'mimo'
  const cloudDialect = config.asr.cloudDialect || 'chat_asr_data_url'
  const cloudModelPlaceholder = getCloudAsrPreset(cloudPreset).modelPlaceholder
  const cloudDialectHelpKey =
    CLOUD_ASR_DIALECTS.find((entry) => entry.id === cloudDialect)?.helpKey ??
    'settings.cloudDialectDataUrlHelp'

  const translationActive = config.translation.enabled || translateOutput
  const activeTargetLanguage = TARGET_LANGUAGES.find(
    (lang) => lang.value === config.translation.targetLanguage,
  )
  const translationModes = [
    translateOutput ? t('settings.health.dictationTranslation') : null,
    config.translation.enabled ? t('settings.health.selectedTextTranslation') : null,
  ]
    .filter(Boolean)
    .join(' · ')
  const targetLanguageLabel = activeTargetLanguage
    ? t(`settings.translation.languages.${activeTargetLanguage.value}`)
    : config.translation.targetLanguage
  const linuxIntegrationReady = Boolean(
    linuxIntegrationStatus?.available &&
    linuxIntegrationStatus.installed &&
    linuxIntegrationStatus.connected &&
    !linuxIntegrationStatus.needsRepair,
  )
  const linuxBackendReady = linuxIntegrationReady || linuxIntegrationStatus?.session === 'x11'

  // 存储位置（便携模式切换）：挂载时读一次当前根；切换成功后提示重启生效——根路径在
  // Rust 侧一次进程内解析固定（`config::resolved_root`），切换只在下次启动生效。
  const [storageStatus, setStorageStatus] = useState<StorageStatus | null>(null)
  const [storageBusy, setStorageBusy] = useState(false)
  const [storageMessage, setStorageMessage] = useState<{
    type: 'success' | 'error'
    text: string
  } | null>(null)

  useEffect(() => {
    window.electronAPI
      .getStorageStatus()
      .then(setStorageStatus)
      .catch((error) => console.error('Failed to load storage status:', error))
  }, [])

  const handleSwitchStorage = async () => {
    if (!storageStatus || storageBusy) return
    setStorageBusy(true)
    setStorageMessage(null)
    try {
      await window.electronAPI.switchStorageRoot(storageStatus.target)
      setStorageMessage({ type: 'success', text: t('settings.storage.restartNotice') })
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error)
      setStorageMessage({ type: 'error', text: t('settings.storage.failed', { message }) })
    } finally {
      setStorageBusy(false)
    }
  }

  // ---- 设置页标题导航与搜索定位 ------------------------------------------
  const platform = window.electronAPI.platform as SettingsPlatform
  const rootRef = useRef<HTMLDivElement>(null)
  const searchContainerRef = useRef<HTMLDivElement>(null)
  const searchInputRef = useRef<HTMLInputElement>(null)
  const navStripRef = useRef<HTMLDivElement>(null)
  const navButtonRefs = useRef<Map<SettingsSectionId, HTMLButtonElement>>(new Map())
  const highlightSectionTimerRef = useRef<number | null>(null)
  const highlightSettingTimerRef = useRef<number | null>(null)
  const programmaticScrollTimerRef = useRef<number | null>(null)
  const programmaticScrollRef = useRef(false)
  const composingRef = useRef(false)

  const [searchInputValue, setSearchInputValue] = useState('')
  const [searchQuery, setSearchQuery] = useState('')
  const [searchDropdownOpen, setSearchDropdownOpen] = useState(false)
  const [selectedResultIndex, setSelectedResultIndex] = useState(0)
  const [activeSectionId, setActiveSectionId] = useState<SettingsSectionId>('general')
  const [highlightedSectionId, setHighlightedSectionId] = useState<SettingsSectionId | null>(null)
  const [highlightedSettingId, setHighlightedSettingId] = useState<string | null>(null)

  const sectionIconMap: Record<SettingsSectionId, typeof SlidersHorizontal> = useMemo(
    () => ({
      general: SlidersHorizontal,
      appearance: Palette,
      asr: Mic,
      refine: Sparkles,
      inject: ClipboardPaste,
      hotkey: KeyRound,
      mouse: MousePointer,
      picker: MousePointer,
      linux: Monitor,
      troubleshooting: ScrollText,
      history: History,
      storage: HardDrive,
    }),
    [],
  )

  const allSectionsMeta = useMemo<SettingsSectionMeta[]>(
    () => [
      {
        id: 'general',
        title: t('settings.appPreferences'),
        description: t('settings.descGeneral'),
        keywords: ['通用', '偏好', 'general', 'language', '语言', 'startup', '开机'],
      },
      {
        id: 'appearance',
        title: t('settings.appearance.title'),
        description: t('settings.appearance.description'),
        keywords: [
          '外观',
          '主题',
          '皮肤',
          '强调色',
          'appearance',
          'theme',
          'accent',
          'skin',
          '叶精灵',
        ],
      },
      {
        id: 'asr',
        title: t('settings.asrConfig'),
        description: t('settings.descAsr'),
        keywords: [
          '语音识别',
          'asr',
          '听写',
          '麦克风',
          'mic',
          '云端',
          '热词',
          'hotword',
          '方言',
          '低音量',
        ],
      },
      {
        id: 'refine',
        title: t('settings.refineAndTranslation'),
        description: t('settings.descRefine'),
        keywords: [
          '润色',
          '翻译',
          'llm',
          '模型',
          '大模型',
          'api',
          'key',
          '密钥',
          '词表',
          '口水词',
          '风格',
          'provider',
          'deepseek',
          'mimo',
          'openai',
          'openrouter',
          'tokendance',
        ],
      },
      {
        id: 'inject',
        title: t('settings.inject.title'),
        description: t('settings.inject.description'),
        keywords: ['注入', '粘贴', '打字机', '流式', 'inject', 'paste', 'typewriter', 'clipboard'],
      },
      {
        id: 'hotkey',
        title: t('hotkey.title'),
        description: t('hotkey.description'),
        keywords: ['快捷键', '热键', '录音键', 'ptt', 'hotkey', 'shortcut'],
      },
      {
        id: 'mouse',
        title: t('settings.mouse.title'),
        description: t('settings.mouse.description'),
        keywords: ['鼠标', '中键', '中键说话', 'mouse', 'middle', 'ptt'],
        platform: 'win32',
      },
      {
        id: 'picker',
        title: t('settings.picker.title'),
        description: t('settings.picker.description'),
        keywords: ['侧键', '鼠标侧键', 'x1', 'x2', '剪贴板', '常用词', '速插', 'picker', 'hub'],
        platform: 'win32',
      },
      {
        id: 'linux',
        title: t('settings.linuxIntegration.title'),
        description: t('settings.linuxIntegration.description'),
        keywords: ['linux', 'omarchy', 'hyprland', 'wayland', 'x11'],
        platform: 'linux',
      },
      {
        id: 'troubleshooting',
        title: t('settings.troubleshooting'),
        description: t('settings.descLogs'),
        keywords: ['日志', '排查', '故障', 'logs', 'log', '诊断'],
      },
      {
        id: 'history',
        title: t('settings.history.title'),
        description: t('settings.history.desc'),
        keywords: ['历史', '记录', '保留', '保留天数', '过期', '清理', 'history', 'retention'],
      },
      {
        id: 'storage',
        title: t('settings.storage.title'),
        description: t('settings.storage.desc'),
        keywords: ['存储', '目录', '路径', '便携', 'appdata', 'storage', 'portable', '位置'],
      },
    ],
    [t],
  )

  const allSearchItems = useMemo<SettingsSearchItemSpec[]>(
    () => [
      {
        id: 'appLanguage',
        sectionId: 'general',
        title: t('settings.appLanguage'),
        description: `${t('settings.systemLanguage')} / ${t('settings.languageChinese')} / ${t('settings.languageEnglish')}`,
        keywords: ['语言', '界面语言', '中文', '英文', 'language', 'i18n', 'locale'],
      },
      {
        id: 'autoLaunch',
        sectionId: 'general',
        title: t('settings.autoLaunch'),
        description: t('settings.autoLaunchHelp'),
        keywords: ['开机', '自启', '启动', 'autostart', 'autoLaunch'],
      },
      {
        id: 'themeStyle',
        sectionId: 'appearance',
        title: t('settings.appearance.themeStyle'),
        description: `${t('theme.scifi')} / ${t('theme.fresh')} / ${t('theme.business')}`,
        keywords: ['主题', '深色', '浅色', '科幻', '清新', '商务', 'dark', 'light', 'theme'],
      },
      {
        id: 'accentColor',
        sectionId: 'appearance',
        title: t('settings.appearance.accentColor'),
        description: t('theme.accent.auto'),
        keywords: ['强调色', '主题色', '颜色', '配色', 'accent', 'color'],
      },
      {
        id: 'capsuleSkin',
        sectionId: 'appearance',
        title: t('settings.appearance.capsuleSkin'),
        description: t('settings.appearance.capsuleSkinHint'),
        keywords: ['胶囊', '皮肤', '形象', '叶精灵', 'pet', 'skin', 'capsule'],
      },
      {
        id: 'microphoneDevice',
        sectionId: 'asr',
        title: t('settings.microphone.label'),
        description: t('settings.microphone.help'),
        keywords: ['麦克风', '话筒', '输入设备', 'microphone', 'mic', 'device'],
      },
      {
        id: 'cloudPreset',
        sectionId: 'asr',
        title: t('settings.cloudPresetLabel'),
        description: t('settings.cloudPresetHelp'),
        keywords: ['服务商', '预设', 'mimo', 'qwen', '千问', '豆包', 'ark', 'openai', 'provider'],
      },
      {
        id: 'asrCloudEndpoint',
        sectionId: 'asr',
        title: `${t('settings.cloudAsrTitle')} · ${t('settings.cloudEndpointLabel')}`,
        description: t('settings.cloudEndpointHelp'),
        keywords: ['asr', 'url', '端点', 'baseurl', 'endpoint'],
      },
      {
        id: 'asrCloudModel',
        sectionId: 'asr',
        title: `${t('settings.cloudAsrTitle')} · ${t('settings.cloudModelLabel')}`,
        description: cloudModelPlaceholder,
        keywords: ['asr', '模型', 'model', 'mimo-v2.5-asr'],
      },
      {
        id: 'asrLanguage',
        sectionId: 'asr',
        title: t('settings.asrLanguageLabel'),
        description: t('settings.asrLanguageHelp'),
        keywords: ['语种', '识别语言', '中文', '英文', 'asr language'],
      },
      {
        id: 'asrCloudApiKey',
        sectionId: 'asr',
        title: `${t('settings.cloudAsrTitle')} · ${t('settings.cloudApiKeyLabel')}`,
        description: t('settings.cloudApiKeyHelp'),
        keywords: ['asr', 'key', '密钥', 'api', 'token'],
      },
      {
        id: 'cloudDialect',
        sectionId: 'asr',
        title: t('settings.cloudDialectLabel'),
        description: t('settings.cloudDialectHelp'),
        keywords: ['方言', 'dialect', 'chat_asr_data_url', 'chat_openai_audio', 'transcribe'],
      },
      {
        id: 'micKeepAlive',
        sectionId: 'asr',
        title: t('settings.micKeepAlive'),
        description: t('settings.micKeepAliveHelp'),
        keywords: ['保温', '预热', '延迟', '丢字', 'keepalive', 'micKeepAlive'],
      },
      {
        id: 'lowVolumeMode',
        sectionId: 'asr',
        title: t('settings.lowVolumeMode'),
        description: t('settings.lowVolumeModeHelp'),
        keywords: ['低音量', '轻声', '增益', '放大', 'lowVolume', 'volume'],
      },
      {
        id: 'hotwords',
        sectionId: 'asr',
        title: t('settings.hotwords'),
        description: t('settings.hotwordsHelp'),
        keywords: ['热词', '热词表', '人名', '专有名词', 'hotwords', 'vocabulary'],
      },
      {
        id: 'llmProvider',
        sectionId: 'refine',
        title: t('settings.llmProvider'),
        description: t('settings.llmConnectionHelp'),
        keywords: ['provider', '服务商', 'deepseek', 'mimo', 'openai', 'openrouter', 'tokendance'],
      },
      {
        id: 'refineEndpoint',
        sectionId: 'refine',
        title: `${t('settings.sectionConnection')} · ${t('settings.refineEndpoint')}`,
        description: t('settings.refineEndpointHelp'),
        keywords: ['base url', '端点', 'endpoint', '接口地址'],
      },
      {
        id: 'refineModel',
        sectionId: 'refine',
        title: `${t('settings.sectionConnection')} · ${t('settings.refineModel')}`,
        description: t('settings.refineModelHelp'),
        keywords: ['模型', 'model', 'mimo-v2.5', 'deepseek'],
      },
      {
        id: 'refineApiKey',
        sectionId: 'refine',
        title: `${t('settings.sectionConnection')} · ${t('settings.refineApiKey')}`,
        description: t('settings.apiKeyMaskHint'),
        keywords: ['api key', 'key', '密钥', 'token', 'tokenDance'],
      },
      {
        id: 'testRefineConnection',
        sectionId: 'refine',
        title: t('settings.testRefineConnection'),
        description: t('settings.connectionTitle'),
        keywords: ['测试连接', '连接测试', '校验', 'test', 'connection'],
      },
      {
        id: 'llmRefineEnabled',
        sectionId: 'refine',
        title: t('settings.llmRefineEnabled'),
        description: t('settings.llmRefineEnabledHelp'),
        keywords: ['润色', '整理', '精炼', 'refine', 'polish'],
      },
      {
        id: 'fillerCleanup',
        sectionId: 'refine',
        title: t('settings.fillerCleanup'),
        description: t('settings.fillerCleanupHelp'),
        keywords: ['口水词', '语气词', '嗯', '呃', 'filler'],
      },
      {
        id: 'userGlossary',
        sectionId: 'refine',
        title: t('settings.userGlossary'),
        description: t('settings.userGlossaryHelp'),
        keywords: ['词表', '用户词表', '术语', '人名', 'glossary'],
      },
      {
        id: 'refineStyle',
        sectionId: 'refine',
        title: t('settings.refineStyle'),
        description: t('settings.refineStyleHelp'),
        keywords: ['风格', '文体', '邮件', '小红书', '周报', '极简', '自定义风格', 'style'],
      },
      {
        id: 'targetLanguage',
        sectionId: 'refine',
        title: t('settings.translation.targetLanguage'),
        description: t('settings.translation.title'),
        keywords: [
          '目标语言',
          '翻译成',
          '翻译语言',
          'english',
          'chinese',
          'japanese',
          'targetLanguage',
        ],
      },
      {
        id: 'translateOutput',
        sectionId: 'refine',
        title: t('settings.translateOutput'),
        description: t('settings.translateOutputHelp'),
        keywords: ['语音翻译', '输入后翻译', '口述翻译', 'dictation translate'],
      },
      {
        id: 'translationEnabled',
        sectionId: 'refine',
        title: t('settings.translation.enable'),
        description: t('settings.translation.enableHelp'),
        keywords: ['翻译快捷键', '选区翻译', '翻译开关', 'translate hotkey'],
      },
      {
        id: 'injectMode',
        sectionId: 'inject',
        title: t('settings.inject.mode'),
        description: t('settings.inject.modeHelp'),
        keywords: [
          '注入模式',
          '粘贴',
          '逐字键入',
          '剪贴板',
          'paste',
          'type',
          'clipboard',
          'inject',
        ],
      },
      {
        id: 'streamTyping',
        sectionId: 'inject',
        title: t('settings.inject.streamTyping'),
        description: t('settings.inject.streamTypingHelp'),
        keywords: ['流式', '打字机', '边打边出', 'streamTyping', 'typewriter'],
      },
      {
        id: 'hotkeyPtt',
        sectionId: 'hotkey',
        title: t('hotkey.pttLabel'),
        description: t('hotkey.pttHint'),
        keywords: ['录音快捷键', '按住说话', 'ptt', 'push to talk', '热键'],
      },
      {
        id: 'hotkeySettings',
        sectionId: 'hotkey',
        title: t('hotkey.settingsLabel'),
        description: t('hotkey.settingsHint'),
        keywords: ['设置快捷键', '打开设置', 'settings hotkey'],
      },
      {
        id: 'hotkeyTranslate',
        sectionId: 'hotkey',
        title: t('hotkey.translateLabel'),
        description: t('hotkey.translateHint'),
        keywords: ['翻译快捷键', '选中翻译', 'translate hotkey'],
      },
      {
        id: 'middleClickPtt',
        sectionId: 'mouse',
        title: t('settings.mouse.middleClickPtt'),
        description: t('settings.mouse.middleClickPttHelp'),
        keywords: ['鼠标中键', '中键说话', '中键录音', 'middle click', 'mouse'],
        platform: 'win32',
      },
      {
        id: 'pickerEnabled',
        sectionId: 'picker',
        title: t('settings.picker.enabled'),
        description: t('settings.picker.enabledHelp'),
        keywords: ['侧键', '快速插入', '速插', 'picker', 'x1', 'x2'],
        platform: 'win32',
      },
      {
        id: 'pickerSideButtons',
        sectionId: 'picker',
        title: `${t('settings.picker.x1Action')} / ${t('settings.picker.x2Action')}`,
        description: t('settings.picker.sideActionHelp'),
        keywords: ['x1', 'x2', '侧键落点', '快捷 hub', 'quick hub', '常用词', '剪贴板'],
        platform: 'win32',
      },
      {
        id: 'pickerClipboard',
        sectionId: 'picker',
        title: t('settings.picker.clipboardEnabled'),
        description: t('settings.picker.clipboardEnabledHelp'),
        keywords: ['剪贴板', '最近复制', '条数上限', '过期', '清空剪贴板', 'clipboard'],
        platform: 'win32',
      },
      {
        id: 'pickerClipboardPrivacy',
        sectionId: 'picker',
        title: t('settings.picker.clipboardFilterSensitive'),
        description: t('settings.picker.clipboardFilterSensitiveHelp'),
        keywords: ['敏感', '隐私', '清空系统剪贴板', '关键词', 'sensitive', 'privacy'],
        platform: 'win32',
      },
      {
        id: 'pickerSnippets',
        sectionId: 'picker',
        title: t('settings.picker.userSnippets'),
        description: t('settings.picker.userSnippetsHelp'),
        keywords: ['常用词', '短语', '落款', '学习候选', 'snippets'],
        platform: 'win32',
      },
      {
        id: 'linuxIntegration',
        sectionId: 'linux',
        title: t('settings.linuxIntegration.title'),
        description: t('settings.linuxIntegration.description'),
        keywords: ['hyprland', 'omarchy', 'wayland', 'x11', 'linux'],
        platform: 'linux',
      },
      {
        id: 'logs',
        sectionId: 'troubleshooting',
        title: t('settings.viewLogs'),
        description: t('settings.logsDescription', {
          days: LOG_RETENTION_DAYS,
          size: LOG_FILE_MAX_SIZE_MB,
        }),
        keywords: ['日志', '查看日志', '排错', 'log', 'logs'],
      },
      {
        id: 'historyRetention',
        sectionId: 'history',
        title: t('settings.history.retentionLabel'),
        description: t('settings.history.retentionHelp'),
        keywords: ['保留时间', '保留天数', '历史清理', '永久保留', 'history', 'retention', 'days'],
      },
      {
        id: 'storageLocation',
        sectionId: 'storage',
        title: t('settings.storage.title'),
        description: t('settings.storage.desc'),
        keywords: ['存储位置', '便携', '安装目录', 'appdata', '数据路径', 'storage', 'portable'],
      },
    ],
    [cloudModelPlaceholder, t],
  )

  const { visibleSections, entries: searchEntries } = useMemo(
    () => buildSettingsSearchIndex(allSectionsMeta, allSearchItems, platform),
    [allSearchItems, allSectionsMeta, platform],
  )

  const sectionTitleMap = useMemo(() => {
    const map = new Map<SettingsSectionId, string>()
    for (const section of visibleSections) {
      map.set(section.id, section.title)
    }
    return map
  }, [visibleSections])

  const trimmedQuery = searchQuery.trim()
  const searchMatches = useMemo(
    () => (trimmedQuery ? searchSettingsEntries(searchEntries, trimmedQuery) : []),
    [searchEntries, trimmedQuery],
  )
  const searchSummary = useMemo(() => summarizeMatchedSections(searchMatches), [searchMatches])
  const isSearching = trimmedQuery.length > 0
  const matchedSettingIds = useMemo(() => {
    const set = new Set<string>()
    for (const { entry } of searchMatches) {
      if (!entry.id.startsWith('section:')) {
        set.add(entry.id)
      }
    }
    return set
  }, [searchMatches])
  const showSection = useCallback(
    (sectionId: SettingsSectionId) =>
      !isSearching || searchSummary.matchedSectionIds.has(sectionId),
    [isSearching, searchSummary.matchedSectionIds],
  )
  const hasAnyMatchedSection = !isSearching || searchSummary.matchedSectionIds.size > 0

  // 搜索过滤后，若当前激活分区已被过滤隐藏，则自动落到首个命中的可见分区。
  useEffect(() => {
    if (!isSearching || searchSummary.matchedSectionIds.size === 0) return
    if (!searchSummary.matchedSectionIds.has(activeSectionId)) {
      const firstMatched = visibleSections.find((s) => searchSummary.matchedSectionIds.has(s.id))
      if (firstMatched) setActiveSectionId(firstMatched.id)
    }
  }, [activeSectionId, isSearching, searchSummary.matchedSectionIds, visibleSections])

  // 快捷键 Ctrl/Cmd+F 聚焦设置搜索框（并拦截 WebView 原生查找栏；弹窗打开时让位弹窗）。
  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (logDialogOpen || changelogOpen) return
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'f') {
        event.preventDefault()
        searchInputRef.current?.focus()
        searchInputRef.current?.select()
        if (searchInputValue.trim()) {
          setSearchDropdownOpen(true)
        }
      }
    }
    window.addEventListener('keydown', handleKeyDown)
    return () => window.removeEventListener('keydown', handleKeyDown)
  }, [changelogOpen, logDialogOpen, searchInputValue])

  // 点击搜索框与下拉面板之外时收起浮层（保留搜索过滤结果便于就地编辑）。
  useEffect(() => {
    if (!searchDropdownOpen) return
    const handlePointerDown = (event: MouseEvent) => {
      if (
        searchContainerRef.current &&
        !searchContainerRef.current.contains(event.target as Node)
      ) {
        setSearchDropdownOpen(false)
      }
    }
    document.addEventListener('mousedown', handlePointerDown)
    return () => document.removeEventListener('mousedown', handlePointerDown)
  }, [searchDropdownOpen])

  useEffect(() => {
    setSelectedResultIndex(0)
  }, [trimmedQuery])

  // 清理定时器。
  useEffect(() => {
    return () => {
      if (highlightSectionTimerRef.current !== null) {
        window.clearTimeout(highlightSectionTimerRef.current)
      }
      if (highlightSettingTimerRef.current !== null) {
        window.clearTimeout(highlightSettingTimerRef.current)
      }
      if (programmaticScrollTimerRef.current !== null) {
        window.clearTimeout(programmaticScrollTimerRef.current)
      }
    }
  }, [])

  const getScrollContainer = useCallback(
    () => (rootRef.current?.closest('.vk-scroll') as HTMLElement | null) ?? null,
    [],
  )

  const getStickyHeight = useCallback(() => {
    const stickyEl = rootRef.current?.querySelector<HTMLElement>('[data-settings-sticky="true"]')
    return stickyEl ? stickyEl.offsetHeight + 16 : 120
  }, [])

  const flashSection = useCallback((sectionId: SettingsSectionId) => {
    setHighlightedSectionId(sectionId)
    if (highlightSectionTimerRef.current !== null) {
      window.clearTimeout(highlightSectionTimerRef.current)
    }
    highlightSectionTimerRef.current = window.setTimeout(() => {
      setHighlightedSectionId(null)
    }, 1500)
  }, [])

  const flashSetting = useCallback((settingId: string) => {
    setHighlightedSettingId(settingId)
    if (highlightSettingTimerRef.current !== null) {
      window.clearTimeout(highlightSettingTimerRef.current)
    }
    highlightSettingTimerRef.current = window.setTimeout(() => {
      setHighlightedSettingId(null)
    }, 1600)
  }, [])

  const scrollElementIntoSettingsView = useCallback(
    (target: HTMLElement) => {
      const scroller = getScrollContainer()
      if (!scroller) {
        target.scrollIntoView({ behavior: 'smooth', block: 'start' })
        return
      }
      programmaticScrollRef.current = true
      if (programmaticScrollTimerRef.current !== null) {
        window.clearTimeout(programmaticScrollTimerRef.current)
      }
      const targetRect = target.getBoundingClientRect()
      const scrollerRect = scroller.getBoundingClientRect()
      const offsetTop = getStickyHeight()
      const nextTop = Math.max(
        0,
        scroller.scrollTop + (targetRect.top - scrollerRect.top) - offsetTop,
      )
      scroller.scrollTo({ top: nextTop, behavior: 'smooth' })
      programmaticScrollTimerRef.current = window.setTimeout(() => {
        programmaticScrollRef.current = false
      }, 480)
    },
    [getScrollContainer, getStickyHeight],
  )

  // 把当前激活的分区胶囊平稳滚进顶部横向导航条的可见范围（不触发外层纵向滚动）。
  useEffect(() => {
    const strip = navStripRef.current
    const btn = navButtonRefs.current.get(activeSectionId)
    if (!strip || !btn) return
    const stripRect = strip.getBoundingClientRect()
    const btnRect = btn.getBoundingClientRect()
    const leftDelta = btnRect.left - stripRect.left
    const rightDelta = btnRect.right - stripRect.right
    if (leftDelta < 12) {
      strip.scrollTo({ left: Math.max(0, strip.scrollLeft + leftDelta - 12), behavior: 'smooth' })
    } else if (rightDelta > -12) {
      strip.scrollTo({ left: strip.scrollLeft + rightDelta + 12, behavior: 'smooth' })
    }
  }, [activeSectionId, isSearching])

  // ScrollSpy：监听主滚动容器滚动，实时更新当前可视分区高亮。
  useEffect(() => {
    const scroller = getScrollContainer()
    if (!scroller) return
    let rafId = 0
    const updateActive = () => {
      if (programmaticScrollRef.current) return
      const stickyOffset = getStickyHeight() + 36
      const sectionEls = rootRef.current?.querySelectorAll<HTMLElement>('section[data-section-id]')
      if (!sectionEls || sectionEls.length === 0) return
      let current: SettingsSectionId | null = null
      for (const el of sectionEls) {
        const id = el.dataset.sectionId as SettingsSectionId | undefined
        if (!id) continue
        const top = el.getBoundingClientRect().top - scroller.getBoundingClientRect().top
        if (top <= stickyOffset) {
          current = id
        } else if (current === null) {
          current = id
          break
        } else {
          break
        }
      }
      if (current) {
        setActiveSectionId((prev) => (prev === current ? prev : current))
      }
    }
    const onScroll = () => {
      cancelAnimationFrame(rafId)
      rafId = requestAnimationFrame(updateActive)
    }
    scroller.addEventListener('scroll', onScroll, { passive: true })
    updateActive()
    return () => {
      cancelAnimationFrame(rafId)
      scroller.removeEventListener('scroll', onScroll)
    }
  }, [getScrollContainer, getStickyHeight, visibleSections, isSearching])

  const performJumpToSection = useCallback(
    (sectionId: SettingsSectionId) => {
      setActiveSectionId(sectionId)
      requestAnimationFrame(() => {
        requestAnimationFrame(() => {
          const el = rootRef.current?.querySelector<HTMLElement>(
            `section[data-section-id="${sectionId}"]`,
          )
          if (el) {
            scrollElementIntoSettingsView(el)
            flashSection(sectionId)
          }
        })
      })
    },
    [flashSection, scrollElementIntoSettingsView],
  )

  const handleSelectSectionNav = useCallback(
    (sectionId: SettingsSectionId) => {
      setSearchDropdownOpen(false)
      if (isSearching) {
        setSearchQuery('')
      }
      performJumpToSection(sectionId)
    },
    [isSearching, performJumpToSection],
  )

  const handleSelectSearchEntry = useCallback(
    (entry: SettingsSearchEntry) => {
      setSearchDropdownOpen(false)
      setActiveSectionId(entry.sectionId)
      if (entry.id.startsWith('section:')) {
        performJumpToSection(entry.sectionId)
        return
      }
      requestAnimationFrame(() => {
        requestAnimationFrame(() => {
          const target = rootRef.current?.querySelector<HTMLElement>(
            `[data-setting-id="${entry.id}"]`,
          )
          if (target) {
            scrollElementIntoSettingsView(target)
            flashSetting(entry.id)
          } else {
            const sectionEl = rootRef.current?.querySelector<HTMLElement>(
              `section[data-section-id="${entry.sectionId}"]`,
            )
            if (sectionEl) {
              scrollElementIntoSettingsView(sectionEl)
              flashSection(entry.sectionId)
            }
          }
        })
      })
    },
    [flashSection, flashSetting, performJumpToSection, scrollElementIntoSettingsView],
  )

  const handleClearSearch = useCallback(() => {
    composingRef.current = false
    setSearchInputValue('')
    setSearchQuery('')
    setSearchDropdownOpen(false)
    searchInputRef.current?.focus()
  }, [])

  const handleNavWheel = useCallback((event: React.WheelEvent<HTMLDivElement>) => {
    const el = navStripRef.current
    if (!el || el.scrollWidth <= el.clientWidth) return
    if (Math.abs(event.deltaY) > Math.abs(event.deltaX)) {
      el.scrollLeft += event.deltaY
    }
  }, [])

  const visibleSearchResults = searchMatches.slice(0, 10)

  return (
    <div ref={rootRef} className="mx-auto min-w-0 max-w-[1040px] px-6 py-5 lg:px-8">
      {/* 吸顶页头 + 搜索 + 分区标题导航：主窗固定 720px 高，滚动到任意位置都能即时搜索与一键跳转 */}
      <div
        data-settings-sticky="true"
        className="sticky top-0 z-20 -mx-2 mb-5 border-b border-border/60 bg-background/95 px-2 pb-3 pt-2 backdrop-blur-sm"
      >
        <div className="flex flex-wrap items-end justify-between gap-3">
          <div className="min-w-0">
            <span className="inline-flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-[0.12em] text-primary">
              <SlidersHorizontal className="h-3 w-3" />
              {t('settings.eyebrow')}
            </span>
            <h1 className="mt-1 font-display text-[24px] font-bold leading-tight tracking-tight text-foreground">
              {t('settings.title')}
            </h1>
          </div>

          {/* 设置搜索框 + 实时下拉直达列表 */}
          <div ref={searchContainerRef} className="relative w-full sm:w-[300px]">
            <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-muted-foreground" />
            <Input
              ref={searchInputRef}
              type="text"
              role="combobox"
              aria-expanded={searchDropdownOpen && isSearching}
              aria-controls="settings-search-results"
              aria-autocomplete="list"
              aria-activedescendant={
                searchDropdownOpen && visibleSearchResults[selectedResultIndex]
                  ? `settings-search-option-${visibleSearchResults[selectedResultIndex].entry.id}`
                  : undefined
              }
              value={searchInputValue}
              placeholder={t('settings.search.placeholder')}
              onFocus={() => {
                if (searchInputValue.trim()) setSearchDropdownOpen(true)
              }}
              onCompositionStart={() => {
                composingRef.current = true
              }}
              onCompositionEnd={(event) => {
                composingRef.current = false
                const next = event.currentTarget.value
                setSearchInputValue(next)
                setSearchQuery(next)
                setSearchDropdownOpen(next.trim().length > 0)
              }}
              onChange={(event) => {
                const next = event.target.value
                setSearchInputValue(next)
                if (
                  composingRef.current ||
                  (event.nativeEvent instanceof InputEvent && event.nativeEvent.isComposing)
                ) {
                  return
                }
                setSearchQuery(next)
                setSearchDropdownOpen(next.trim().length > 0)
              }}
              onKeyDown={(event) => {
                if (
                  composingRef.current ||
                  event.nativeEvent.isComposing ||
                  event.keyCode === 229
                ) {
                  return
                }
                if (event.key === 'ArrowDown' && visibleSearchResults.length > 0) {
                  event.preventDefault()
                  setSearchDropdownOpen(true)
                  setSelectedResultIndex((prev) => (prev + 1) % visibleSearchResults.length)
                } else if (event.key === 'ArrowUp' && visibleSearchResults.length > 0) {
                  event.preventDefault()
                  setSearchDropdownOpen(true)
                  setSelectedResultIndex(
                    (prev) =>
                      (prev - 1 + visibleSearchResults.length) % visibleSearchResults.length,
                  )
                } else if (
                  event.key === 'Enter' &&
                  searchDropdownOpen &&
                  visibleSearchResults.length > 0
                ) {
                  event.preventDefault()
                  const picked =
                    visibleSearchResults[selectedResultIndex] ?? visibleSearchResults[0]
                  if (picked) handleSelectSearchEntry(picked.entry)
                } else if (event.key === 'Escape') {
                  if (searchInputValue) {
                    event.preventDefault()
                    handleClearSearch()
                  } else {
                    setSearchDropdownOpen(false)
                    searchInputRef.current?.blur()
                  }
                }
              }}
              className="no-drag h-9 bg-card/90 pl-9 pr-16 text-[13px]"
            />
            {searchInputValue ? (
              <button
                type="button"
                onClick={handleClearSearch}
                title={t('settings.search.clear')}
                aria-label={t('settings.search.clear')}
                className="no-drag absolute right-2.5 top-1/2 grid h-5 w-5 -translate-y-1/2 cursor-pointer place-items-center rounded-md text-muted-foreground transition-colors hover:bg-secondary hover:text-foreground"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            ) : (
              <kbd className="pointer-events-none absolute right-2.5 top-1/2 hidden -translate-y-1/2 rounded border border-border/80 bg-secondary/70 px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground sm:inline-block">
                {platform === 'darwin' ? '⌘F' : t('settings.search.shortcutHint')}
              </kbd>
            )}

            {/* 搜索结果下拉直达列表 */}
            {searchDropdownOpen && isSearching && (
              <div
                id="settings-search-results"
                role="listbox"
                className="absolute right-0 top-full z-30 mt-1.5 w-full min-w-[290px] overflow-hidden rounded-xl border bg-popover text-popover-foreground shadow-xl"
              >
                {visibleSearchResults.length > 0 ? (
                  <div className="max-h-[290px] overflow-y-auto py-1">
                    <div className="flex items-center justify-between border-b border-border/60 px-3 py-1.5 text-[11px] font-medium text-muted-foreground">
                      <span>
                        {t('settings.search.matchedCount', { count: searchMatches.length })}
                      </span>
                      <span>{t('settings.search.resultsTitle')}</span>
                    </div>
                    {visibleSearchResults.map(({ entry }, idx) => {
                      const active = idx === selectedResultIndex
                      return (
                        <button
                          key={entry.id}
                          id={`settings-search-option-${entry.id}`}
                          type="button"
                          role="option"
                          aria-selected={active}
                          onMouseEnter={() => setSelectedResultIndex(idx)}
                          onMouseDown={(event) => {
                            event.preventDefault()
                          }}
                          onClick={() => handleSelectSearchEntry(entry)}
                          className={cn(
                            'flex w-full cursor-pointer items-center justify-between gap-2.5 px-3 py-2 text-left transition-colors',
                            active ? 'bg-accent text-accent-foreground' : 'hover:bg-secondary/70',
                          )}
                        >
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center gap-1.5">
                              <span className="truncate text-[13px] font-medium text-foreground">
                                <HighlightText text={entry.title} query={trimmedQuery} />
                              </span>
                              <span className="shrink-0 rounded-md bg-secondary px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground">
                                {sectionTitleMap.get(entry.sectionId) ?? entry.sectionTitle}
                              </span>
                            </div>
                            {entry.description ? (
                              <p className="mt-0.5 truncate text-[11px] text-muted-foreground">
                                <HighlightText text={entry.description} query={trimmedQuery} />
                              </p>
                            ) : null}
                          </div>
                          {active ? (
                            <CornerDownLeft className="h-3.5 w-3.5 shrink-0 text-primary" />
                          ) : null}
                        </button>
                      )
                    })}
                  </div>
                ) : (
                  <div className="px-4 py-4 text-center">
                    <p className="text-[13px] font-semibold text-foreground">
                      {t('settings.search.noResultsTitle')}
                    </p>
                    <p className="mt-1 text-xs text-muted-foreground">
                      {t('settings.search.noResultsDesc')}
                    </p>
                  </div>
                )}
              </div>
            )}
          </div>
        </div>

        {/* 分区标题导航条 */}
        <div className="mt-2.5 flex items-center gap-2">
          <nav
            ref={navStripRef}
            aria-label={t('settings.search.navAriaLabel')}
            onWheel={handleNavWheel}
            className="flex min-w-0 flex-1 items-center gap-1.5 overflow-x-auto py-0.5 [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
          >
            {visibleSections.map((section) => {
              const Icon = sectionIconMap[section.id]
              const isCurrent = activeSectionId === section.id
              const matchedCount = isSearching
                ? (searchSummary.matchesBySection.get(section.id)?.length ?? 0)
                : 0
              const dimmed = isSearching && matchedCount === 0
              return (
                <button
                  key={section.id}
                  ref={(el) => {
                    if (el) navButtonRefs.current.set(section.id, el)
                    else navButtonRefs.current.delete(section.id)
                  }}
                  type="button"
                  onClick={() => handleSelectSectionNav(section.id)}
                  aria-current={isCurrent ? 'true' : undefined}
                  className={cn(
                    'no-drag inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-lg px-2 py-1 text-[12px] font-medium transition-colors',
                    isCurrent && !dimmed
                      ? 'bg-primary/12 text-primary ring-1 ring-primary/30'
                      : dimmed
                        ? 'text-muted-foreground/45 hover:bg-secondary/60 hover:text-muted-foreground'
                        : 'text-muted-foreground hover:bg-secondary hover:text-foreground',
                  )}
                >
                  <Icon className="h-3.5 w-3.5 shrink-0 opacity-85" />
                  <span>{section.title}</span>
                  {isSearching && matchedCount > 0 ? (
                    <span className="tnum rounded-full bg-primary/15 px-1.5 py-px text-[10px] font-semibold text-primary">
                      {matchedCount}
                    </span>
                  ) : null}
                </button>
              )
            })}
          </nav>
          {isSearching && (
            <button
              type="button"
              onClick={handleClearSearch}
              className="no-drag shrink-0 cursor-pointer rounded-lg bg-secondary px-2.5 py-1 text-xs font-medium text-foreground transition-colors hover:bg-accent"
            >
              {t('settings.search.showAll')}
            </button>
          )}
        </div>
      </div>

      {/* lg（1024px）而不是 xl（1280px）：主窗固定 1100px 且不可缩放，xl 永不命中，
          会把自动保存状态 / 连接体检 / 版本更新整条右栏吞掉（0.19 审计 high）。 */}
      <div className="grid items-start gap-5 lg:grid-cols-[minmax(0,1fr)_256px]">
        <div className="flex min-w-0 flex-col gap-4">
          {isSearching && !hasAnyMatchedSection && (
            <div className="rounded-2xl border bg-card px-6 py-10 text-center shadow-sm">
              <div className="mx-auto grid h-12 w-12 place-items-center rounded-2xl bg-accent text-accent-foreground">
                <Search className="h-5 w-5" />
              </div>
              <h2 className="mt-3 text-[15px] font-semibold text-foreground">
                {t('settings.search.noResultsTitle')}
              </h2>
              <p className="mt-1 text-xs text-muted-foreground">
                {t('settings.search.noResultsDesc')}
              </p>
              <div className="mt-4 flex flex-wrap justify-center gap-1.5">
                {visibleSections.map((section) => {
                  const Icon = sectionIconMap[section.id]
                  return (
                    <button
                      key={section.id}
                      type="button"
                      onClick={() => handleSelectSectionNav(section.id)}
                      className="no-drag inline-flex cursor-pointer items-center gap-1.5 rounded-lg border bg-secondary/60 px-2.5 py-1 text-xs font-medium text-foreground transition-colors hover:bg-accent"
                    >
                      <Icon className="h-3.5 w-3.5 text-primary" />
                      {section.title}
                    </button>
                  )
                })}
              </div>
            </div>
          )}

          {/* 通用 */}
          {showSection('general') && (
            <SectionCard
              id="settings-section-general"
              sectionId="general"
              icon={<SlidersHorizontal className="h-[18px] w-[18px]" />}
              title={t('settings.appPreferences')}
              desc={t('settings.descGeneral')}
              highlight={highlightedSectionId === 'general'}
              query={trimmedQuery}
            >
              <SettingAnchor
                id="appLanguage"
                searchHit={isSearching && matchedSettingIds.has('appLanguage')}
                highlight={highlightedSettingId === 'appLanguage'}
                className="space-y-2"
              >
                <Label htmlFor="appLanguage">{t('settings.appLanguage')}</Label>
                <Select value={config.app.language} onValueChange={handleAppLanguageChange}>
                  <SelectTrigger id="appLanguage" className="no-drag w-full cursor-pointer">
                    <SelectValue placeholder={t('settings.languagePlaceholder')} />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="system">{t('settings.systemLanguage')}</SelectItem>
                    <SelectItem value="zh">{t('settings.languageChinese')}</SelectItem>
                    <SelectItem value="en">{t('settings.languageEnglish')}</SelectItem>
                  </SelectContent>
                </Select>
              </SettingAnchor>
              <SettingAnchor
                id="autoLaunch"
                searchHit={isSearching && matchedSettingIds.has('autoLaunch')}
                highlight={highlightedSettingId === 'autoLaunch'}
                className="mt-5"
              >
                <ToggleRow
                  title={t('settings.autoLaunch')}
                  desc={t('settings.autoLaunchHelp')}
                  checked={config.app.autoLaunch ?? false}
                  onChange={(checked) =>
                    setConfig((prev) => ({ ...prev, app: { ...prev.app, autoLaunch: checked } }))
                  }
                />
              </SettingAnchor>
            </SectionCard>
          )}

          {/* 外观 */}
          {showSection('appearance') && (
            <SectionCard
              id="settings-section-appearance"
              sectionId="appearance"
              icon={<Palette className="h-[18px] w-[18px]" />}
              title={t('settings.appearance.title')}
              desc={t('settings.appearance.description')}
              highlight={highlightedSectionId === 'appearance'}
              query={trimmedQuery}
            >
              <div className="space-y-5">
                <SettingAnchor
                  id="themeStyle"
                  searchHit={isSearching && matchedSettingIds.has('themeStyle')}
                  highlight={highlightedSettingId === 'themeStyle'}
                  className="space-y-2"
                >
                  <Label>{t('settings.appearance.themeStyle')}</Label>
                  <div className="no-drag grid grid-cols-3 gap-2">
                    {THEME_OPTIONS.map((option) => {
                      const selected = theme === option.id
                      return (
                        <button
                          key={option.id}
                          type="button"
                          onClick={() => setTheme(option.id)}
                          aria-pressed={selected}
                          aria-label={t(option.nameKey)}
                          className={cn(
                            'cursor-pointer rounded-xl border bg-card p-2 text-left transition-all hover:border-primary/50 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none',
                            selected ? 'border-primary ring-1 ring-primary' : 'border-border',
                          )}
                        >
                          <div
                            className="mb-1.5 h-11 rounded-lg p-2"
                            style={{ background: option.previewBg }}
                          >
                            <div className="flex items-center gap-1.5">
                              <span
                                className="h-3 w-3 shrink-0 rounded-full"
                                style={{ background: option.previewPrimary }}
                              />
                              <span
                                className="h-1.5 flex-1 rounded-full"
                                style={{ background: option.previewFg, opacity: 0.35 }}
                              />
                            </div>
                            <div className="mt-2 flex items-center gap-1.5">
                              <span
                                className="h-1.5 w-8 rounded-full"
                                style={{ background: option.previewPrimary, opacity: 0.9 }}
                              />
                              <span
                                className="h-1.5 w-5 rounded-full"
                                style={{ background: option.previewFg, opacity: 0.22 }}
                              />
                            </div>
                          </div>
                          <span className="block truncate text-[12.5px] font-medium text-foreground">
                            {t(option.nameKey)}
                          </span>
                        </button>
                      )
                    })}
                  </div>
                </SettingAnchor>
                <SettingAnchor
                  id="accentColor"
                  searchHit={isSearching && matchedSettingIds.has('accentColor')}
                  highlight={highlightedSettingId === 'accentColor'}
                  className="space-y-2"
                >
                  <Label>{t('settings.appearance.accentColor')}</Label>
                  <AccentSelector value={accent} onChange={setAccent} />
                </SettingAnchor>
                <SettingAnchor
                  id="capsuleSkin"
                  searchHit={isSearching && matchedSettingIds.has('capsuleSkin')}
                  highlight={highlightedSettingId === 'capsuleSkin'}
                  className="space-y-2"
                >
                  <Label>{t('settings.appearance.capsuleSkin')}</Label>
                  <div className="no-drag grid grid-cols-2 gap-2">
                    {(['classic', 'pet'] as const).map((option) => {
                      const selected = capsuleSkin === option
                      return (
                        <button
                          key={option}
                          type="button"
                          onClick={() => setCapsuleSkin(option)}
                          aria-pressed={selected}
                          aria-label={t(
                            option === 'pet'
                              ? 'settings.appearance.capsuleSkinPet'
                              : 'settings.appearance.capsuleSkinClassic',
                          )}
                          className={cn(
                            'cursor-pointer rounded-xl border bg-card p-2 text-left transition-all hover:border-primary/50 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none',
                            selected ? 'border-primary ring-1 ring-primary' : 'border-border',
                          )}
                        >
                          <div className="mb-1.5 flex h-11 items-center justify-center rounded-lg bg-neutral-950/90">
                            {option === 'pet' ? (
                              <Pet state="idle" size={32} />
                            ) : (
                              <span className="flex h-6 w-6 items-center justify-center rounded-full bg-white/10 text-neutral-300">
                                <Mic className="h-3 w-3" />
                              </span>
                            )}
                          </div>
                          <span className="block truncate text-[12.5px] font-medium text-foreground">
                            {t(
                              option === 'pet'
                                ? 'settings.appearance.capsuleSkinPet'
                                : 'settings.appearance.capsuleSkinClassic',
                            )}
                          </span>
                        </button>
                      )
                    })}
                  </div>
                  <p className="text-[11px] leading-relaxed text-muted-foreground">
                    {t('settings.appearance.capsuleSkinHint')}
                  </p>
                </SettingAnchor>
              </div>
            </SectionCard>
          )}

          {/* 语音识别 */}
          {showSection('asr') && (
            <SectionCard
              id="settings-section-asr"
              sectionId="asr"
              icon={<Mic className="h-[18px] w-[18px]" />}
              title={t('settings.asrConfig')}
              desc={t('settings.descAsr')}
              highlight={highlightedSectionId === 'asr'}
              query={trimmedQuery}
            >
              <SettingAnchor
                id="microphoneDevice"
                searchHit={isSearching && matchedSettingIds.has('microphoneDevice')}
                highlight={highlightedSettingId === 'microphoneDevice'}
                className="space-y-2"
              >
                <Label htmlFor="microphoneDevice">{t('settings.microphone.label')}</Label>
                <div className="flex items-center gap-2">
                  <Select value={selectedMicrophoneValue} onValueChange={handleMicrophoneChange}>
                    <SelectTrigger
                      id="microphoneDevice"
                      className="no-drag min-w-0 flex-1 cursor-pointer"
                    >
                      <SelectValue placeholder={t('settings.microphone.placeholder')} />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value={MICROPHONE_INPUT.SYSTEM_DEFAULT_ID}>
                        {t('settings.microphone.systemDefault')}
                      </SelectItem>
                      {microphoneDevices.map((device) => (
                        <SelectItem key={device.deviceId} value={device.deviceId}>
                          {device.label}
                        </SelectItem>
                      ))}
                      {selectedMicrophoneUnavailable ? (
                        <SelectItem value={selectedMicrophoneDeviceId}>
                          {t('settings.microphone.unavailableOption', {
                            label: selectedMicrophoneLabel,
                          })}
                        </SelectItem>
                      ) : null}
                      {microphoneDevices.length === 0 ? (
                        <SelectItem value={NO_MICROPHONE_SELECT_VALUE} disabled>
                          {t('settings.microphone.noDevices')}
                        </SelectItem>
                      ) : null}
                    </SelectContent>
                  </Select>
                  <Button
                    type="button"
                    variant="secondary"
                    size="sm"
                    onClick={() => void loadMicrophoneDevices()}
                    disabled={loadingMicrophones}
                    className="no-drag shrink-0 cursor-pointer"
                  >
                    <RefreshCw className={cn('h-4 w-4', loadingMicrophones && 'animate-spin')} />
                    {loadingMicrophones
                      ? t('settings.microphone.detecting')
                      : t('settings.microphone.refresh')}
                  </Button>
                </div>
                {microphoneError ? (
                  <p className="text-xs leading-relaxed text-destructive">{microphoneError}</p>
                ) : (
                  <p className="text-xs leading-relaxed text-muted-foreground">
                    {t('settings.microphone.help')}
                  </p>
                )}
                {selectedMicrophoneUnavailable ? (
                  <div className="flex items-start gap-2 rounded-lg border border-yellow-500/30 bg-yellow-500/10 px-3 py-2.5 text-xs leading-relaxed text-muted-foreground">
                    <AlertTriangle className="mt-px h-4 w-4 shrink-0 text-yellow-600 dark:text-yellow-500" />
                    {t('settings.microphone.unavailableHelp')}
                  </div>
                ) : null}
              </SettingAnchor>

              <div className="mt-4 space-y-3">
                <div className="space-y-4 rounded-lg border border-border/60 p-3">
                  <p className="flex items-center gap-2 text-[11px] font-semibold uppercase tracking-[0.05em] text-muted-foreground">
                    <Cloud className="h-3.5 w-3.5" />
                    {t('settings.cloudAsrTitle')}
                  </p>
                  <SettingAnchor
                    id="cloudPreset"
                    searchHit={isSearching && matchedSettingIds.has('cloudPreset')}
                    highlight={highlightedSettingId === 'cloudPreset'}
                    className="space-y-2"
                  >
                    <Label htmlFor="cloudPreset">{t('settings.cloudPresetLabel')}</Label>
                    <Select
                      value={cloudPreset}
                      onValueChange={(presetId) =>
                        setConfig((prev) => ({
                          ...prev,
                          asr: applyCloudAsrPreset(prev.asr, presetId),
                        }))
                      }
                    >
                      <SelectTrigger id="cloudPreset" className="no-drag cursor-pointer">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {CLOUD_ASR_PRESETS.map((preset) => (
                          <SelectItem key={preset.id} value={preset.id}>
                            {t(preset.labelKey)}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                    <p className="text-xs text-muted-foreground">{t('settings.cloudPresetHelp')}</p>
                  </SettingAnchor>
                  <SettingAnchor
                    id="asrCloudEndpoint"
                    searchHit={isSearching && matchedSettingIds.has('asrCloudEndpoint')}
                    highlight={highlightedSettingId === 'asrCloudEndpoint'}
                    className="space-y-2"
                  >
                    <Label htmlFor="asrCloudEndpoint">
                      {t('settings.cloudEndpointLabel')} <span className="text-primary">*</span>
                    </Label>
                    <Input
                      id="asrCloudEndpoint"
                      type="text"
                      value={config.asr.cloudEndpoint ?? ''}
                      onChange={(e) =>
                        setConfig((prev) => ({
                          ...prev,
                          asr: { ...prev.asr, cloudEndpoint: e.target.value },
                        }))
                      }
                      placeholder="https://api.xiaomimimo.com/v1"
                      className="no-drag font-mono"
                    />
                    <p className="text-xs text-muted-foreground">
                      {t('settings.cloudEndpointHelp')}
                    </p>
                  </SettingAnchor>
                  <SettingAnchor
                    id="asrCloudModel"
                    searchHit={isSearching && matchedSettingIds.has('asrCloudModel')}
                    highlight={highlightedSettingId === 'asrCloudModel'}
                    className="space-y-2"
                  >
                    <Label htmlFor="asrCloudModel">{t('settings.cloudModelLabel')}</Label>
                    <Input
                      id="asrCloudModel"
                      type="text"
                      value={config.asr.cloudModel ?? ''}
                      onChange={(e) =>
                        setConfig((prev) => ({
                          ...prev,
                          asr: { ...prev.asr, cloudModel: e.target.value },
                        }))
                      }
                      placeholder={cloudModelPlaceholder}
                      className="no-drag font-mono"
                    />
                  </SettingAnchor>
                  <SettingAnchor
                    id="asrLanguage"
                    searchHit={isSearching && matchedSettingIds.has('asrLanguage')}
                    highlight={highlightedSettingId === 'asrLanguage'}
                    className="space-y-2"
                  >
                    <Label htmlFor="asrLanguage">{t('settings.asrLanguageLabel')}</Label>
                    <Select
                      value={config.asr.language ?? 'auto'}
                      onValueChange={(value) =>
                        setConfig((prev) => ({
                          ...prev,
                          asr: { ...prev.asr, language: value as AsrLanguage },
                        }))
                      }
                    >
                      <SelectTrigger id="asrLanguage" className="no-drag cursor-pointer">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="auto">{t('settings.asrLanguageAuto')}</SelectItem>
                        <SelectItem value="zh">{t('settings.asrLanguageZh')}</SelectItem>
                        <SelectItem value="en">{t('settings.asrLanguageEn')}</SelectItem>
                      </SelectContent>
                    </Select>
                    <p className="text-xs text-muted-foreground">{t('settings.asrLanguageHelp')}</p>
                  </SettingAnchor>
                  <SettingAnchor
                    id="asrCloudApiKey"
                    searchHit={isSearching && matchedSettingIds.has('asrCloudApiKey')}
                    highlight={highlightedSettingId === 'asrCloudApiKey'}
                    className="space-y-2"
                  >
                    <Label htmlFor="asrCloudApiKey">
                      {t('settings.cloudApiKeyLabel')} <span className="text-primary">*</span>
                    </Label>
                    {/* 与 LLM 密钥同一脱敏契约：填写阶段明文可核对，保存确认后仅显示掩码。 */}
                    <Input
                      id="asrCloudApiKey"
                      type={
                        (config.asr.cloudApiKey ?? '') === STORED_SECRET_PLACEHOLDER
                          ? 'password'
                          : 'text'
                      }
                      value={config.asr.cloudApiKey ?? ''}
                      onChange={(e) => {
                        const nextValue = stripStoredSecretPlaceholder(
                          e.target.value,
                          config.asr.cloudApiKey ?? '',
                        )
                        setConfig((prev) => ({
                          ...prev,
                          asr: { ...prev.asr, cloudApiKey: nextValue },
                        }))
                      }}
                      onFocus={(event) => {
                        if ((config.asr.cloudApiKey ?? '') === STORED_SECRET_PLACEHOLDER) {
                          event.currentTarget.select()
                        }
                      }}
                      placeholder={t('settings.cloudApiKeyPlaceholder')}
                      className="no-drag font-mono"
                    />
                    {(config.asr.cloudApiKey ?? '') !== STORED_SECRET_PLACEHOLDER ? (
                      <p className="text-xs text-muted-foreground">
                        {t('settings.apiKeyMaskHint')}
                      </p>
                    ) : null}
                    <p className="text-xs text-muted-foreground">{t('settings.cloudApiKeyHelp')}</p>
                  </SettingAnchor>
                  {cloudPreset === 'custom' ? (
                    <SettingAnchor
                      id="cloudDialect"
                      searchHit={isSearching && matchedSettingIds.has('cloudDialect')}
                      highlight={highlightedSettingId === 'cloudDialect'}
                      className="space-y-2"
                    >
                      <Label htmlFor="cloudDialect">{t('settings.cloudDialectLabel')}</Label>
                      <Select
                        value={cloudDialect}
                        onValueChange={(dialect) =>
                          setConfig((prev) => ({
                            ...prev,
                            asr: { ...prev.asr, cloudDialect: dialect as CloudDialect },
                          }))
                        }
                      >
                        <SelectTrigger id="cloudDialect" className="no-drag cursor-pointer">
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          {CLOUD_ASR_DIALECTS.map((dialect) => (
                            <SelectItem key={dialect.id} value={dialect.id}>
                              {t(dialect.labelKey)}
                            </SelectItem>
                          ))}
                        </SelectContent>
                      </Select>
                      <p className="text-xs text-muted-foreground">{t(cloudDialectHelpKey)}</p>
                    </SettingAnchor>
                  ) : null}
                </div>
              </div>

              <InlineFeedback status={asrTestStatus} testId="asr-test-status" />

              <div className="mt-4 flex items-start gap-2 rounded-lg border border-yellow-500/30 bg-yellow-500/10 px-3 py-2.5 text-xs leading-relaxed text-muted-foreground">
                <AlertTriangle className="mt-px h-4 w-4 shrink-0 text-yellow-600 dark:text-yellow-500" />
                {t('settings.durationWarning')}
              </div>

              <div className="mt-4 space-y-4 border-t pt-4">
                <SettingAnchor
                  id="micKeepAlive"
                  searchHit={isSearching && matchedSettingIds.has('micKeepAlive')}
                  highlight={highlightedSettingId === 'micKeepAlive'}
                >
                  <ToggleRow
                    title={t('settings.micKeepAlive')}
                    desc={t('settings.micKeepAliveHelp')}
                    checked={config.asr.micKeepAlive ?? true}
                    onChange={(checked) =>
                      setConfig((prev) => ({
                        ...prev,
                        asr: { ...prev.asr, micKeepAlive: checked },
                      }))
                    }
                  />
                </SettingAnchor>
                <SettingAnchor
                  id="lowVolumeMode"
                  searchHit={isSearching && matchedSettingIds.has('lowVolumeMode')}
                  highlight={highlightedSettingId === 'lowVolumeMode'}
                >
                  <ToggleRow
                    title={t('settings.lowVolumeMode')}
                    desc={t('settings.lowVolumeModeHelp')}
                    checked={config.asr.lowVolumeMode ?? true}
                    onChange={(checked) =>
                      setConfig((prev) => ({
                        ...prev,
                        asr: { ...prev.asr, lowVolumeMode: checked },
                      }))
                    }
                  />
                </SettingAnchor>
              </div>

              <SettingAnchor
                id="hotwords"
                searchHit={isSearching && matchedSettingIds.has('hotwords')}
                highlight={highlightedSettingId === 'hotwords'}
                className="mt-5 space-y-2 border-t pt-4"
              >
                <Label htmlFor="hotwords">{t('settings.hotwords')}</Label>
                <Textarea
                  id="hotwords"
                  className="no-drag min-h-24 font-mono text-xs"
                  placeholder={t('settings.hotwordsPlaceholder')}
                  value={hotwordsDraft}
                  onChange={(event) => handleHotwordsChange(event.target.value)}
                />
                <p className="text-xs text-muted-foreground">{t('settings.hotwordsHelp')}</p>
                <p className="text-xs text-muted-foreground">{t('settings.hotwordsLimitHint')}</p>
              </SettingAnchor>
            </SectionCard>
          )}

          {/* 润色与翻译 */}
          {showSection('refine') && (
            <SectionCard
              id="settings-section-refine"
              sectionId="refine"
              icon={<Sparkles className="h-[18px] w-[18px]" />}
              title={t('settings.refineAndTranslation')}
              desc={t('settings.descRefine')}
              highlight={highlightedSectionId === 'refine'}
              query={trimmedQuery}
            >
              {/* 共享 LLM 连接 */}
              <p className="mb-4 flex items-center gap-2 text-[11px] font-semibold uppercase tracking-[0.05em] text-muted-foreground">
                <Plug className="h-3.5 w-3.5" />
                {t('settings.llmConnectionHelp')}
              </p>

              <SettingAnchor
                id="llmProvider"
                searchHit={isSearching && matchedSettingIds.has('llmProvider')}
                highlight={highlightedSettingId === 'llmProvider'}
                className="space-y-2"
              >
                <Label>{t('settings.llmProvider')}</Label>
                <Segmented
                  value={currentLLMProvider}
                  onChange={handleLLMProviderChange}
                  options={llmProviderOptions}
                />
                <p className="text-xs text-muted-foreground">
                  {t('settings.llmProviderHelp', { endpoint: activeLLMConnection.endpoint })}
                </p>
              </SettingAnchor>

              {currentLLMProvider === 'mimo' && (
                <div className="mt-4 space-y-4">
                  <SettingAnchor
                    id="refineEndpoint"
                    searchHit={isSearching && matchedSettingIds.has('refineEndpoint')}
                    highlight={highlightedSettingId === 'refineEndpoint'}
                    className="space-y-2"
                  >
                    <Label htmlFor="mimoEndpoint">
                      {t('settings.refineEndpoint')} <span className="text-primary">*</span>
                    </Label>
                    <Input
                      id="mimoEndpoint"
                      type="text"
                      value={
                        normalizedLLMRefineConfig.mimo?.endpoint ?? 'https://api.xiaomimimo.com/v1'
                      }
                      onChange={(e) => handleMimoConfigChange('endpoint', e.target.value)}
                      placeholder="https://api.xiaomimimo.com/v1"
                      className="no-drag font-mono"
                    />
                  </SettingAnchor>
                  <SettingAnchor
                    id="refineModel"
                    searchHit={isSearching && matchedSettingIds.has('refineModel')}
                    highlight={highlightedSettingId === 'refineModel'}
                    className="space-y-2"
                  >
                    <Label htmlFor="mimoModel">
                      {t('settings.refineModel')} <span className="text-primary">*</span>
                    </Label>
                    <Input
                      id="mimoModel"
                      value={normalizedLLMRefineConfig.mimo?.model ?? 'mimo-v2.5'}
                      onChange={(e) => handleMimoConfigChange('model', e.target.value)}
                      placeholder="mimo-v2.5"
                    />
                    <p className="text-xs text-muted-foreground">
                      {t('settings.mimoModelHelp', {
                        url: 'https://mimo.mi.com/docs/zh-CN/quick-start/summary/model',
                      })}
                    </p>
                  </SettingAnchor>
                </div>
              )}

              {currentLLMProvider === 'openai' && (
                <div className="mt-4 space-y-4">
                  <div className="space-y-2">
                    <Label htmlFor="openAIModel">
                      {t('settings.refineModel')} <span className="text-primary">*</span>
                    </Label>
                    <Select
                      value={normalizedLLMRefineConfig.openai.model}
                      onValueChange={handleOpenAIModelChange}
                    >
                      <SelectTrigger id="openAIModel" className="no-drag w-full cursor-pointer">
                        <SelectValue placeholder={LLM_PROVIDERS.DEFAULT_OPENAI_MODEL} />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value={LLM_PROVIDERS.DEFAULT_OPENAI_MODEL}>
                          {LLM_PROVIDERS.DEFAULT_OPENAI_MODEL}
                        </SelectItem>
                      </SelectContent>
                    </Select>
                  </div>
                </div>
              )}

              {currentLLMProvider === 'deepseek' && (
                <div className="mt-4 space-y-4">
                  <SettingAnchor
                    id="refineModel"
                    searchHit={isSearching && matchedSettingIds.has('refineModel')}
                    highlight={highlightedSettingId === 'refineModel'}
                    className="space-y-2"
                  >
                    <Label htmlFor="deepSeekModel">
                      {t('settings.refineModel')} <span className="text-primary">*</span>
                    </Label>
                    <Select
                      value={normalizedLLMRefineConfig.deepseek.model}
                      onValueChange={handleDeepSeekModelChange}
                    >
                      <SelectTrigger id="deepSeekModel" className="no-drag w-full cursor-pointer">
                        <SelectValue placeholder="DeepSeek · V4.1 Flash" />
                      </SelectTrigger>
                      <SelectContent>
                        {builtInDeepSeekModels.map((model) => (
                          <SelectItem key={model} value={model}>
                            DeepSeek · V4.1 Flash
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </SettingAnchor>
                </div>
              )}

              {currentLLMProvider === 'openrouter' && (
                <div className="mt-4 space-y-4">
                  <SettingAnchor
                    id="refineModel"
                    searchHit={isSearching && matchedSettingIds.has('refineModel')}
                    highlight={highlightedSettingId === 'refineModel'}
                    className="space-y-2"
                  >
                    <Label htmlFor="openRouterModel">
                      {t('settings.refineModel')} <span className="text-primary">*</span>
                    </Label>
                    <Select
                      value={normalizedLLMRefineConfig.openrouter.model}
                      onValueChange={handleOpenRouterModelChange}
                    >
                      <SelectTrigger id="openRouterModel" className="no-drag w-full cursor-pointer">
                        <SelectValue placeholder={LLM_PROVIDERS.DEFAULT_OPENROUTER_MODEL} />
                      </SelectTrigger>
                      <SelectContent>
                        {LLM_PROVIDERS.OPENROUTER_MODELS.map((model) => (
                          <SelectItem key={model.id} value={model.id}>
                            {model.label}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </SettingAnchor>
                </div>
              )}

              {currentLLMProvider === 'tokendance' && (
                <div className="mt-4 space-y-4">
                  <SettingAnchor
                    id="refineModel"
                    searchHit={isSearching && matchedSettingIds.has('refineModel')}
                    highlight={highlightedSettingId === 'refineModel'}
                    className="space-y-2"
                  >
                    <Label htmlFor="tokenDanceModel">
                      {t('settings.refineModel')} <span className="text-primary">*</span>
                    </Label>
                    <Select
                      value={normalizedLLMRefineConfig.tokendance.model}
                      onValueChange={handleTokenDanceModelChange}
                    >
                      <SelectTrigger id="tokenDanceModel" className="no-drag w-full cursor-pointer">
                        <SelectValue placeholder={LLM_PROVIDERS.DEFAULT_TOKENDANCE_MODEL} />
                      </SelectTrigger>
                      <SelectContent>
                        {LLM_PROVIDERS.TOKENDANCE_MODELS.map((model) => (
                          <SelectItem key={model.id} value={model.id}>
                            {model.label}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </SettingAnchor>

                  <div className="space-y-2">
                    <Button
                      variant="outline"
                      size="sm"
                      onClick={() => void handleTokenDanceConnect()}
                      disabled={connectingTokenDance}
                      className="no-drag cursor-pointer"
                    >
                      <KeyRound className="h-4 w-4" />
                      {connectingTokenDance
                        ? t('settings.tokenDanceConnecting')
                        : t('settings.tokenDanceConnect')}
                    </Button>
                    <p className="text-xs text-muted-foreground">
                      {t('settings.tokenDanceConnectHelp')}
                    </p>
                  </div>
                </div>
              )}

              {isCustomLLMProvider && (
                <div className="mt-4 space-y-4">
                  <SettingAnchor
                    id="refineEndpoint"
                    searchHit={isSearching && matchedSettingIds.has('refineEndpoint')}
                    highlight={highlightedSettingId === 'refineEndpoint'}
                    className="space-y-2"
                  >
                    <Label htmlFor="customRefineEndpoint">
                      {t('settings.refineEndpoint')} <span className="text-primary">*</span>
                    </Label>
                    <Input
                      id="customRefineEndpoint"
                      type="text"
                      value={config.llmRefine.custom.endpoint}
                      onChange={(e) => handleCustomConfigChange('endpoint', e.target.value)}
                      onBlur={handleCustomEndpointBlur}
                      placeholder={t('settings.refineEndpointPlaceholder')}
                      className="no-drag font-mono"
                    />
                  </SettingAnchor>

                  <SettingAnchor
                    id="refineModel"
                    searchHit={isSearching && matchedSettingIds.has('refineModel')}
                    highlight={highlightedSettingId === 'refineModel'}
                    className="space-y-2"
                  >
                    <Label htmlFor="customRefineModel">
                      {t('settings.refineModel')} <span className="text-primary">*</span>
                    </Label>
                    <Input
                      id="customRefineModel"
                      type="text"
                      value={config.llmRefine.custom.model}
                      onChange={(e) => handleCustomConfigChange('model', e.target.value)}
                      placeholder={t('settings.refineModelPlaceholder')}
                      className="no-drag font-mono"
                    />
                  </SettingAnchor>
                </div>
              )}

              <SettingAnchor
                id="refineApiKey"
                searchHit={isSearching && matchedSettingIds.has('refineApiKey')}
                highlight={highlightedSettingId === 'refineApiKey'}
                className="mt-5 space-y-2"
              >
                <Label htmlFor="refineApiKey">
                  {t('settings.refineApiKey')} <span className="text-primary">*</span>
                </Label>
                {/*
                脱敏契约：填写/粘贴阶段明文可见（可核对）；自动保存完成（确认）后
                值变为 STORED_SECRET_PLACEHOLDER 并以密码点显示，且不再提供任何
                查看入口（无眼睛按钮、无 getConfigSecret 调用）。
              */}
                <Input
                  id="refineApiKey"
                  type={
                    activeLLMConnection.apiKey === STORED_SECRET_PLACEHOLDER ? 'password' : 'text'
                  }
                  value={activeLLMConnection.apiKey}
                  onChange={(e) => {
                    const nextValue = stripStoredSecretPlaceholder(
                      e.target.value,
                      activeLLMConnection.apiKey,
                    )
                    if (currentLLMProvider === 'openai') {
                      handleOpenAIApiKeyChange(nextValue)
                    } else if (currentLLMProvider === 'deepseek') {
                      handleDeepSeekApiKeyChange(nextValue)
                    } else if (currentLLMProvider === 'openrouter') {
                      handleOpenRouterApiKeyChange(nextValue)
                    } else if (currentLLMProvider === 'tokendance') {
                      handleTokenDanceApiKeyChange(nextValue)
                    } else if (currentLLMProvider === 'mimo') {
                      handleMimoConfigChange('apiKey', nextValue)
                    } else {
                      handleCustomConfigChange('apiKey', nextValue)
                    }
                  }}
                  onFocus={(event) => {
                    if (activeLLMConnection.apiKey === STORED_SECRET_PLACEHOLDER) {
                      event.currentTarget.select()
                    }
                  }}
                  placeholder={t(
                    currentLLMProvider === 'openai'
                      ? 'settings.openAIApiKeyPlaceholder'
                      : currentLLMProvider === 'openrouter'
                        ? 'settings.openRouterApiKeyPlaceholder'
                        : currentLLMProvider === 'tokendance'
                          ? 'settings.tokenDanceApiKeyPlaceholder'
                          : currentLLMProvider === 'deepseek'
                            ? 'settings.deepSeekApiKeyPlaceholder'
                            : 'settings.refineApiKeyPlaceholder',
                  )}
                  className="no-drag font-mono"
                />
                {activeLLMConnection.apiKey !== STORED_SECRET_PLACEHOLDER ? (
                  <p className="text-xs text-muted-foreground">{t('settings.apiKeyMaskHint')}</p>
                ) : null}
              </SettingAnchor>

              {refineValidationMessage && (
                <Alert
                  variant="destructive"
                  className="mt-4"
                  data-testid="refine-validation-status"
                >
                  <AlertTriangle className="h-4 w-4" />
                  <AlertDescription>{refineValidationMessage}</AlertDescription>
                </Alert>
              )}

              <SettingAnchor
                id="testRefineConnection"
                searchHit={isSearching && matchedSettingIds.has('testRefineConnection')}
                highlight={highlightedSettingId === 'testRefineConnection'}
                className="mt-5 space-y-3"
              >
                <Button
                  variant="outline"
                  size="sm"
                  onClick={handleTestRefineConnection}
                  disabled={testingRefine || !canTestRefine}
                  className="no-drag cursor-pointer"
                >
                  <Plug className="h-4 w-4" />
                  {testingRefine
                    ? t('settings.testingRefineConnection')
                    : t('settings.testRefineConnection')}
                </Button>
                <InlineFeedback status={refineTestStatus} testId="refine-test-status" />
              </SettingAnchor>

              {/* 文本润色 */}
              <div className="mt-5 border-t pt-5">
                <p className="mb-4 flex items-center gap-2 text-[11px] font-semibold uppercase tracking-[0.05em] text-muted-foreground">
                  <Sparkles className="h-3.5 w-3.5" />
                  {t('settings.llmRefineConfig')}
                </p>
                <SettingAnchor
                  id="llmRefineEnabled"
                  searchHit={isSearching && matchedSettingIds.has('llmRefineEnabled')}
                  highlight={highlightedSettingId === 'llmRefineEnabled'}
                >
                  <ToggleRow
                    title={t('settings.llmRefineEnabled')}
                    desc={t('settings.llmRefineEnabledHelp')}
                    checked={llmRefineEnabled}
                    disabled={testingRefine}
                    onChange={(checked) => void handleRefineEnabledChange(checked)}
                  />
                </SettingAnchor>

                <SettingAnchor
                  id="fillerCleanup"
                  searchHit={isSearching && matchedSettingIds.has('fillerCleanup')}
                  highlight={highlightedSettingId === 'fillerCleanup'}
                  className="mt-5 space-y-2"
                >
                  <Label htmlFor="fillerCleanup">{t('settings.fillerCleanup')}</Label>
                  <Select
                    value={normalizedLLMRefineConfig.fillerCleanup}
                    onValueChange={(value) => handleFillerCleanupChange(value as FillerCleanupMode)}
                  >
                    <SelectTrigger id="fillerCleanup" className="no-drag w-full">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="off">{t('settings.fillerCleanupOff')}</SelectItem>
                      <SelectItem value="rules">{t('settings.fillerCleanupRules')}</SelectItem>
                      <SelectItem value="llm">{t('settings.fillerCleanupLlm')}</SelectItem>
                    </SelectContent>
                  </Select>
                  <p className="text-xs text-muted-foreground">{t('settings.fillerCleanupHelp')}</p>
                  {normalizedLLMRefineConfig.fillerCleanup === 'llm' && !llmRefineEnabled && (
                    <p className="text-xs text-muted-foreground">
                      {t('settings.fillerCleanupLlmHint')}
                    </p>
                  )}
                </SettingAnchor>

                <SettingAnchor
                  id="userGlossary"
                  searchHit={isSearching && matchedSettingIds.has('userGlossary')}
                  highlight={highlightedSettingId === 'userGlossary'}
                  className="mt-5 space-y-2"
                >
                  <Label htmlFor="userGlossary">{t('settings.userGlossary')}</Label>
                  <Textarea
                    id="userGlossary"
                    className="no-drag min-h-24 font-mono text-xs"
                    placeholder={t('settings.userGlossaryPlaceholder')}
                    value={userGlossaryDraft}
                    onChange={(event) => handleUserGlossaryChange(event.target.value)}
                  />
                  <p className="text-xs text-muted-foreground">{t('settings.userGlossaryHelp')}</p>
                </SettingAnchor>

                <SettingAnchor
                  id="refineStyle"
                  searchHit={isSearching && matchedSettingIds.has('refineStyle')}
                  highlight={highlightedSettingId === 'refineStyle'}
                  className="mt-5 space-y-2"
                >
                  <Label htmlFor="refineStyle">{t('settings.refineStyle')}</Label>
                  <Select
                    value={normalizedLLMRefineConfig.refineStyle}
                    onValueChange={(value) => handleRefineStyleChange(value as RefineStyle)}
                  >
                    <SelectTrigger id="refineStyle" className="no-drag w-full">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {REFINE_STYLES.map((style) => (
                        <SelectItem key={style} value={style}>
                          {t(`settings.refineStyleOption.${style}`)}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                  <p className="text-xs text-muted-foreground">{t('settings.refineStyleHelp')}</p>
                  {normalizedLLMRefineConfig.refineStyle === 'custom' ? (
                    <>
                      <Textarea
                        id="refineStyleCustom"
                        className="no-drag min-h-20 font-mono text-xs"
                        placeholder={t('settings.refineStyleCustomPlaceholder')}
                        value={refineStyleCustomDraft}
                        onChange={(event) => handleRefineStyleCustomChange(event.target.value)}
                      />
                      <p
                        className={cn(
                          'tnum text-right text-[11px]',
                          // 码点口径与落盘一致（500 字截断不落盘，计数实时提示）。
                          [...refineStyleCustomDraft].length > MAX_REFINE_STYLE_CUSTOM_LENGTH
                            ? 'text-destructive'
                            : 'text-muted-foreground',
                        )}
                      >
                        {[...refineStyleCustomDraft].length} / {MAX_REFINE_STYLE_CUSTOM_LENGTH}
                      </p>
                    </>
                  ) : null}
                </SettingAnchor>
              </div>

              {/* 翻译 */}
              <div className="mt-5 border-t pt-5">
                <p className="mb-4 flex items-center gap-2 text-[11px] font-semibold uppercase tracking-[0.05em] text-muted-foreground">
                  <Languages className="h-3.5 w-3.5" />
                  {t('settings.translation.title')}
                </p>

                <SettingAnchor
                  id="targetLanguage"
                  searchHit={isSearching && matchedSettingIds.has('targetLanguage')}
                  highlight={highlightedSettingId === 'targetLanguage'}
                  className="space-y-2"
                >
                  <Label htmlFor="targetLanguage">{t('settings.translation.targetLanguage')}</Label>
                  <Select
                    value={
                      TARGET_LANGUAGES.some(
                        (lang) => lang.value === config.translation.targetLanguage,
                      )
                        ? config.translation.targetLanguage
                        : 'english'
                    }
                    onValueChange={(value) =>
                      setConfig((prev) => ({
                        ...prev,
                        translation: { ...prev.translation, targetLanguage: value },
                      }))
                    }
                  >
                    <SelectTrigger id="targetLanguage" className="no-drag w-full cursor-pointer">
                      <SelectValue placeholder={t('settings.translation.languages.english')} />
                    </SelectTrigger>
                    <SelectContent>
                      {TARGET_LANGUAGES.map((lang) => (
                        <SelectItem key={lang.value} value={lang.value}>
                          {t(`settings.translation.languages.${lang.value}`)}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </SettingAnchor>

                <SettingAnchor
                  id="translateOutput"
                  searchHit={isSearching && matchedSettingIds.has('translateOutput')}
                  highlight={highlightedSettingId === 'translateOutput'}
                  className="mt-5"
                >
                  <ToggleRow
                    title={t('settings.translateOutput')}
                    desc={t('settings.translateOutputHelp')}
                    checked={translateOutput}
                    disabled={testingRefine}
                    onChange={(checked) => void handleTranslateOutputChange(checked)}
                  />
                </SettingAnchor>

                <SettingAnchor
                  id="translationEnabled"
                  searchHit={isSearching && matchedSettingIds.has('translationEnabled')}
                  highlight={highlightedSettingId === 'translationEnabled'}
                  className="mt-5"
                >
                  <ToggleRow
                    title={t('settings.translation.enable')}
                    desc={t('settings.translation.enableHelp')}
                    checked={config.translation.enabled}
                    disabled={testingRefine}
                    onChange={(checked) => void handleTranslationEnabledChange(checked)}
                  />
                </SettingAnchor>
              </div>
            </SectionCard>
          )}

          {/* 文本注入（设计 2.2：兼容回退，全平台） */}
          {showSection('inject') && (
            <SectionCard
              id="settings-section-inject"
              sectionId="inject"
              icon={<ClipboardPaste className="h-[18px] w-[18px]" />}
              title={t('settings.inject.title')}
              desc={t('settings.inject.description')}
              highlight={highlightedSectionId === 'inject'}
              query={trimmedQuery}
            >
              <SettingAnchor
                id="injectMode"
                searchHit={isSearching && matchedSettingIds.has('injectMode')}
                highlight={highlightedSettingId === 'injectMode'}
                className="space-y-1.5"
              >
                <Label htmlFor="injectMode">{t('settings.inject.mode')}</Label>
                <Select
                  value={config.inject?.mode ?? 'auto'}
                  onValueChange={(value) =>
                    setConfig((prev) => ({
                      ...prev,
                      inject: normalizeInjectConfig({ ...prev.inject, mode: toInjectMode(value) }),
                    }))
                  }
                >
                  <SelectTrigger id="injectMode" className="no-drag w-full">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="auto">{t('settings.inject.modeAuto')}</SelectItem>
                    <SelectItem value="paste">{t('settings.inject.modePaste')}</SelectItem>
                    <SelectItem value="type">{t('settings.inject.modeType')}</SelectItem>
                    <SelectItem value="clipboard">{t('settings.inject.modeClipboard')}</SelectItem>
                  </SelectContent>
                </Select>
                <p className="text-sm text-muted-foreground">{t('settings.inject.modeHelp')}</p>
              </SettingAnchor>

              <SettingAnchor
                id="streamTyping"
                searchHit={isSearching && matchedSettingIds.has('streamTyping')}
                highlight={highlightedSettingId === 'streamTyping'}
                className="mt-5"
              >
                <ToggleRow
                  title={t('settings.inject.streamTyping')}
                  desc={t('settings.inject.streamTypingHelp')}
                  checked={config.inject?.streamTyping ?? true}
                  onChange={(checked) =>
                    setConfig((prev) => ({
                      ...prev,
                      inject: normalizeInjectConfig({ ...prev.inject, streamTyping: checked }),
                    }))
                  }
                />
              </SettingAnchor>
            </SectionCard>
          )}

          {/* 快捷键 */}
          {showSection('hotkey') && (
            <div className="space-y-3">
              <HotkeySettings
                id="settings-section-hotkey"
                sectionId="hotkey"
                highlight={highlightedSectionId === 'hotkey'}
                highlightedItem={highlightedSettingId}
                matchedItems={isSearching ? matchedSettingIds : undefined}
                query={trimmedQuery}
                value={config.hotkey}
                originalValue={originalConfig?.hotkey ?? null}
                isLoading={isConfigLoading}
                onChange={(hotkey) => setConfig((prev) => ({ ...prev, hotkey }))}
              />
              {hotkeyValidationMessage && (
                <Alert variant="destructive" data-testid="hotkey-validation-status">
                  <AlertTriangle className="h-4 w-4" />
                  <AlertDescription>{hotkeyValidationMessage}</AlertDescription>
                </Alert>
              )}
            </div>
          )}

          {/* 鼠标触发（仅 Windows：中键 PTT 依赖 WH_MOUSE_LL 钩子） */}
          {window.electronAPI.platform === 'win32' && (
            <>
              {showSection('mouse') && (
                <SectionCard
                  id="settings-section-mouse"
                  sectionId="mouse"
                  icon={<MousePointer className="h-[18px] w-[18px]" />}
                  title={t('settings.mouse.title')}
                  desc={t('settings.mouse.description')}
                  highlight={highlightedSectionId === 'mouse'}
                  query={trimmedQuery}
                >
                  <SettingAnchor
                    id="middleClickPtt"
                    searchHit={isSearching && matchedSettingIds.has('middleClickPtt')}
                    highlight={highlightedSettingId === 'middleClickPtt'}
                  >
                    <ToggleRow
                      title={t('settings.mouse.middleClickPtt')}
                      desc={t('settings.mouse.middleClickPttHelp')}
                      checked={config.mouse?.middleClickPtt ?? false}
                      disabled={isConfigLoading}
                      onChange={(checked) =>
                        setConfig((prev) => ({
                          ...prev,
                          mouse: { ...prev.mouse, middleClickPtt: checked },
                        }))
                      }
                    />
                  </SettingAnchor>
                </SectionCard>
              )}

              {/* 快速插入面板（仅 Windows：侧键 X1/X2 依赖同一个 WH_MOUSE_LL 钩子） */}
              {showSection('picker') && (
                <SectionCard
                  id="settings-section-picker"
                  sectionId="picker"
                  icon={<MousePointer className="h-[18px] w-[18px]" />}
                  title={t('settings.picker.title')}
                  desc={t('settings.picker.description')}
                  highlight={highlightedSectionId === 'picker'}
                  query={trimmedQuery}
                >
                  <div className="space-y-4">
                    <SettingAnchor
                      id="pickerEnabled"
                      searchHit={isSearching && matchedSettingIds.has('pickerEnabled')}
                      highlight={highlightedSettingId === 'pickerEnabled'}
                    >
                      <ToggleRow
                        title={t('settings.picker.enabled')}
                        desc={t('settings.picker.enabledHelp')}
                        checked={config.picker?.enabled ?? true}
                        disabled={isConfigLoading}
                        onChange={(checked) => handlePickerChange({ enabled: checked })}
                      />
                    </SettingAnchor>
                    <SettingAnchor
                      id="pickerSideButtons"
                      searchHit={isSearching && matchedSettingIds.has('pickerSideButtons')}
                      highlight={highlightedSettingId === 'pickerSideButtons'}
                      className="space-y-3"
                    >
                      <div className="grid gap-2 sm:grid-cols-2">
                        <div className="space-y-1.5">
                          <Label htmlFor="pickerX1">{t('settings.picker.x1Action')}</Label>
                          <Select
                            value={config.picker?.x1Action ?? 'snippets'}
                            onValueChange={(value) =>
                              handlePickerChange({ x1Action: toPickerFocusAction(value) })
                            }
                          >
                            <SelectTrigger id="pickerX1" className="no-drag w-full">
                              <SelectValue />
                            </SelectTrigger>
                            <SelectContent>
                              <SelectItem value="snippets">
                                {t('settings.picker.actionSnippets')}
                              </SelectItem>
                              <SelectItem value="clipboard">
                                {t('settings.picker.actionClipboard')}
                              </SelectItem>
                              <SelectItem value="both">
                                {t('settings.picker.actionBoth')}
                              </SelectItem>
                              <SelectItem value="hub">{t('settings.picker.actionHub')}</SelectItem>
                            </SelectContent>
                          </Select>
                        </div>
                        <div className="space-y-1.5">
                          <Label htmlFor="pickerX2">{t('settings.picker.x2Action')}</Label>
                          <Select
                            value={config.picker?.x2Action ?? 'clipboard'}
                            onValueChange={(value) =>
                              handlePickerChange({ x2Action: toPickerFocusAction(value) })
                            }
                          >
                            <SelectTrigger id="pickerX2" className="no-drag w-full">
                              <SelectValue />
                            </SelectTrigger>
                            <SelectContent>
                              <SelectItem value="snippets">
                                {t('settings.picker.actionSnippets')}
                              </SelectItem>
                              <SelectItem value="clipboard">
                                {t('settings.picker.actionClipboard')}
                              </SelectItem>
                              <SelectItem value="both">
                                {t('settings.picker.actionBoth')}
                              </SelectItem>
                              <SelectItem value="hub">{t('settings.picker.actionHub')}</SelectItem>
                            </SelectContent>
                          </Select>
                        </div>
                      </div>
                      <p className="text-sm text-muted-foreground">
                        {t('settings.picker.sideActionHelp')}
                      </p>
                    </SettingAnchor>

                    <SettingAnchor
                      id="pickerClipboard"
                      searchHit={isSearching && matchedSettingIds.has('pickerClipboard')}
                      highlight={highlightedSettingId === 'pickerClipboard'}
                      className="space-y-4"
                    >
                      <ToggleRow
                        title={t('settings.picker.clipboardEnabled')}
                        desc={t('settings.picker.clipboardEnabledHelp')}
                        checked={config.picker?.clipboardEnabled ?? true}
                        disabled={isConfigLoading}
                        onChange={(checked) => handlePickerChange({ clipboardEnabled: checked })}
                      />
                      <div className="grid gap-2 sm:grid-cols-2">
                        <div className="space-y-1.5">
                          <Label htmlFor="pickerClipboardLimit">
                            {t('settings.picker.clipboardLimit')}
                          </Label>
                          <Select
                            value={String(config.picker?.clipboardLimit ?? 30)}
                            onValueChange={(value) =>
                              handlePickerChange({ clipboardLimit: Number(value) })
                            }
                          >
                            <SelectTrigger id="pickerClipboardLimit" className="no-drag w-full">
                              <SelectValue />
                            </SelectTrigger>
                            <SelectContent>
                              {['10', '20', '30', '50', '100'].map((limit) => (
                                <SelectItem key={limit} value={limit}>
                                  {limit}
                                </SelectItem>
                              ))}
                            </SelectContent>
                          </Select>
                        </div>
                        <div className="space-y-1.5">
                          <Label htmlFor="pickerClipboardTtl">
                            {t('settings.picker.clipboardTtlMinutes')}
                          </Label>
                          {(() => {
                            const ttlValue = config.picker?.clipboardTtlMinutes ?? 0
                            const ttlOptions = [
                              { value: 0, label: t('settings.picker.clipboardTtlNever') },
                              { value: 5, label: t('settings.picker.clipboardTtl5m') },
                              { value: 30, label: t('settings.picker.clipboardTtl30m') },
                              { value: 60, label: t('settings.picker.clipboardTtl1h') },
                              { value: 1440, label: t('settings.picker.clipboardTtl1d') },
                            ]
                            if (!ttlOptions.some((opt) => opt.value === ttlValue)) {
                              ttlOptions.push({
                                value: ttlValue,
                                label: `${ttlValue} min`,
                              })
                            }
                            return (
                              <Select
                                value={String(ttlValue)}
                                onValueChange={(value) =>
                                  handlePickerChange({ clipboardTtlMinutes: Number(value) })
                                }
                              >
                                <SelectTrigger id="pickerClipboardTtl" className="no-drag w-full">
                                  <SelectValue />
                                </SelectTrigger>
                                <SelectContent>
                                  {ttlOptions.map((option) => (
                                    <SelectItem key={option.value} value={String(option.value)}>
                                      {option.label}
                                    </SelectItem>
                                  ))}
                                </SelectContent>
                              </Select>
                            )
                          })()}
                        </div>
                      </div>
                      <p className="text-xs text-muted-foreground">
                        {t('settings.picker.clipboardTtlMinutesHelp')}
                      </p>
                    </SettingAnchor>

                    <SettingAnchor
                      id="pickerClipboardPrivacy"
                      searchHit={isSearching && matchedSettingIds.has('pickerClipboardPrivacy')}
                      highlight={highlightedSettingId === 'pickerClipboardPrivacy'}
                      className="space-y-4"
                    >
                      <ToggleRow
                        title={t('settings.picker.clipboardFilterSensitive')}
                        desc={t('settings.picker.clipboardFilterSensitiveHelp')}
                        checked={config.picker?.clipboardFilterSensitive ?? true}
                        disabled={isConfigLoading}
                        onChange={(checked) =>
                          handlePickerChange({ clipboardFilterSensitive: checked })
                        }
                      />

                      {(config.picker?.clipboardFilterSensitive ?? true) && (
                        <div className="space-y-4">
                          <div className="space-y-1.5">
                            <Label htmlFor="clipboardCustomKeywords">
                              {t('settings.picker.clipboardCustomKeywords')}
                            </Label>
                            <Textarea
                              id="clipboardCustomKeywords"
                              className="no-drag min-h-[72px]"
                              disabled={isConfigLoading}
                              placeholder={t('settings.picker.clipboardCustomKeywordsPlaceholder')}
                              value={clipboardKeywordsDraft}
                              onChange={(event) =>
                                handleClipboardKeywordsChange(
                                  event.target.value,
                                  !(
                                    event.nativeEvent instanceof InputEvent &&
                                    event.nativeEvent.isComposing
                                  ),
                                )
                              }
                              onCompositionEnd={(event) =>
                                handleClipboardKeywordsChange(event.currentTarget.value, true)
                              }
                            />
                            <p className="text-xs text-muted-foreground">
                              {t('settings.picker.clipboardCustomKeywordsHelp')}
                            </p>
                          </div>

                          <div className="space-y-1.5">
                            <Label htmlFor="pickerClipboardClearSeconds">
                              {t('settings.picker.clipboardClearSystemSeconds')}
                            </Label>
                            {(() => {
                              const clearValue = config.picker?.clipboardClearSystemSeconds ?? 30
                              const clearOptions = [
                                { value: 0, label: t('settings.picker.clipboardClearOff') },
                                {
                                  value: 15,
                                  label: t('settings.picker.clipboardClearSeconds', {
                                    seconds: 15,
                                  }),
                                },
                                {
                                  value: 30,
                                  label: t('settings.picker.clipboardClearSeconds', {
                                    seconds: 30,
                                  }),
                                },
                                {
                                  value: 60,
                                  label: t('settings.picker.clipboardClearSeconds', {
                                    seconds: 60,
                                  }),
                                },
                                {
                                  value: 120,
                                  label: t('settings.picker.clipboardClearSeconds', {
                                    seconds: 120,
                                  }),
                                },
                              ]
                              if (!clearOptions.some((opt) => opt.value === clearValue)) {
                                clearOptions.push({
                                  value: clearValue,
                                  label: t('settings.picker.clipboardClearSeconds', {
                                    seconds: clearValue,
                                  }),
                                })
                              }
                              return (
                                <Select
                                  value={String(clearValue)}
                                  onValueChange={(value) =>
                                    handlePickerChange({
                                      clipboardClearSystemSeconds: Number(value),
                                    })
                                  }
                                >
                                  <SelectTrigger
                                    id="pickerClipboardClearSeconds"
                                    className="no-drag w-full sm:w-64"
                                  >
                                    <SelectValue />
                                  </SelectTrigger>
                                  <SelectContent>
                                    {clearOptions.map((option) => (
                                      <SelectItem key={option.value} value={String(option.value)}>
                                        {option.label}
                                      </SelectItem>
                                    ))}
                                  </SelectContent>
                                </Select>
                              )
                            })()}
                            <p className="text-xs text-muted-foreground">
                              {t('settings.picker.clipboardClearSystemSecondsHelp')}
                            </p>
                          </div>
                        </div>
                      )}

                      <div>
                        <Button
                          type="button"
                          variant="outline"
                          className="no-drag"
                          disabled={isConfigLoading || clearingClipboard}
                          onClick={handleClearClipboard}
                        >
                          {t('settings.picker.clearClipboard')}
                        </Button>
                      </div>
                    </SettingAnchor>

                    <SettingAnchor
                      id="pickerSnippets"
                      searchHit={isSearching && matchedSettingIds.has('pickerSnippets')}
                      highlight={highlightedSettingId === 'pickerSnippets'}
                      className="space-y-4"
                    >
                      <ToggleRow
                        title={t('settings.picker.learnSnippets')}
                        desc={t('settings.picker.learnSnippetsHelp')}
                        checked={config.picker?.learnSnippets ?? true}
                        disabled={isConfigLoading}
                        onChange={(checked) => handlePickerChange({ learnSnippets: checked })}
                      />
                      <div className="space-y-1.5">
                        <Label htmlFor="userSnippets">{t('settings.picker.userSnippets')}</Label>
                        <Textarea
                          id="userSnippets"
                          className="no-drag min-h-[96px]"
                          disabled={isConfigLoading}
                          placeholder={t('settings.picker.userSnippetsPlaceholder')}
                          value={userSnippetsDraft}
                          onChange={(event) =>
                            handleUserSnippetsChange(
                              event.target.value,
                              !(
                                event.nativeEvent instanceof InputEvent &&
                                event.nativeEvent.isComposing
                              ),
                            )
                          }
                          onCompositionEnd={(event) =>
                            handleUserSnippetsChange(event.currentTarget.value, true)
                          }
                        />
                        <p className="text-xs text-muted-foreground">
                          {t('settings.picker.userSnippetsHelp')}
                        </p>
                      </div>
                      {snippetCandidates.length > 0 && (
                        <div className="space-y-1.5">
                          <Label>{t('settings.picker.candidates')}</Label>
                          <p className="text-xs text-muted-foreground">
                            {t('settings.picker.candidatesHelp')}
                          </p>
                          <div className="flex flex-wrap gap-1.5">
                            {snippetCandidates.map((candidate) => (
                              <button
                                key={candidate}
                                type="button"
                                className="no-drag rounded-full bg-primary/10 px-2.5 py-1 text-xs text-foreground ring-1 ring-primary/25 transition-colors hover:bg-primary/20"
                                onClick={() => handleConfirmCandidate(candidate)}
                              >
                                + {candidate}
                              </button>
                            ))}
                          </div>
                        </div>
                      )}
                    </SettingAnchor>
                  </div>
                </SectionCard>
              )}
            </>
          )}

          {window.electronAPI.platform === 'linux' && showSection('linux') && (
            <SectionCard
              id="settings-section-linux"
              sectionId="linux"
              icon={<Monitor className="h-[18px] w-[18px]" />}
              title={t('settings.linuxIntegration.title')}
              desc={t('settings.linuxIntegration.description')}
              highlight={highlightedSectionId === 'linux'}
              query={trimmedQuery}
            >
              <SettingAnchor
                id="linuxIntegration"
                searchHit={isSearching && matchedSettingIds.has('linuxIntegration')}
                highlight={highlightedSettingId === 'linuxIntegration'}
                className="space-y-4"
              >
                <div className="flex items-start justify-between gap-4">
                  <div>
                    <p className="text-sm font-semibold text-foreground">
                      {linuxIntegrationStatus?.session === 'x11'
                        ? t('settings.linuxIntegration.x11Ready')
                        : linuxIntegrationReady
                          ? t('settings.linuxIntegration.ready')
                          : linuxIntegrationStatus?.installed
                            ? t('settings.linuxIntegration.installedNeedsRepair')
                            : t('settings.linuxIntegration.notInstalled')}
                    </p>
                    <p className="mt-1 text-xs leading-relaxed text-muted-foreground">
                      {t('settings.linuxIntegration.session', {
                        session: linuxIntegrationStatus
                          ? t(
                              `settings.linuxIntegration.sessions.${linuxIntegrationStatus.session}`,
                            )
                          : '—',
                      })}
                    </p>
                  </div>
                  <span
                    className={cn(
                      'shrink-0 rounded-full px-2.5 py-1 text-[11px] font-semibold',
                      linuxBackendReady
                        ? 'bg-success/10 text-success'
                        : 'bg-warning/10 text-warning',
                    )}
                  >
                    {linuxBackendReady
                      ? t('settings.linuxIntegration.connected')
                      : t('settings.linuxIntegration.actionRequired')}
                  </span>
                </div>

                {linuxIntegrationStatus && !linuxIntegrationStatus.available && (
                  <Alert>
                    <Info className="h-4 w-4" />
                    <AlertDescription>
                      {linuxIntegrationStatus.session === 'x11'
                        ? t('settings.linuxIntegration.x11Fallback')
                        : t('settings.linuxIntegration.waylandUnsupported')}
                    </AlertDescription>
                  </Alert>
                )}

                {linuxIntegrationStatus?.conflicts.length ? (
                  <Alert variant="destructive">
                    <AlertTriangle className="h-4 w-4" />
                    <AlertDescription>
                      {t('settings.linuxIntegration.conflicts', {
                        conflicts: linuxIntegrationStatus.conflicts.join(', '),
                      })}
                    </AlertDescription>
                  </Alert>
                ) : null}

                {linuxIntegrationError && (
                  <Alert variant="destructive">
                    <AlertTriangle className="h-4 w-4" />
                    <AlertDescription>{linuxIntegrationError}</AlertDescription>
                  </Alert>
                )}

                {linuxIntegrationStatus?.configPath && (
                  <div className="rounded-lg border bg-secondary/50 p-3">
                    <p className="text-[11px] font-semibold uppercase tracking-wide text-muted-foreground">
                      {t('settings.linuxIntegration.configPath')}
                    </p>
                    <p className="mt-1 break-all font-mono text-xs text-foreground">
                      {linuxIntegrationStatus.configPath}
                    </p>
                    <p className="mt-2 text-xs leading-relaxed text-muted-foreground">
                      {t('settings.linuxIntegration.backupHelp')}
                    </p>
                  </div>
                )}

                <div className="flex flex-wrap gap-2">
                  <Button
                    variant="outline"
                    size="sm"
                    onClick={() => void handleInstallLinuxIntegration()}
                    disabled={
                      linuxIntegrationBusy ||
                      saveStatus?.state === 'saving' ||
                      !linuxIntegrationStatus?.available ||
                      Boolean(linuxIntegrationStatus?.error) ||
                      Boolean(linuxIntegrationStatus?.conflicts.length)
                    }
                    className="no-drag cursor-pointer"
                  >
                    {linuxIntegrationBusy
                      ? t('settings.linuxIntegration.working')
                      : linuxIntegrationStatus?.installed
                        ? t('settings.linuxIntegration.repair')
                        : t('settings.linuxIntegration.install')}
                  </Button>
                  {linuxIntegrationStatus?.installed && (
                    <Button
                      variant="ghost"
                      size="sm"
                      onClick={() => void handleRemoveLinuxIntegration()}
                      disabled={linuxIntegrationBusy || !linuxIntegrationStatus.available}
                      className="no-drag cursor-pointer text-muted-foreground"
                    >
                      {t('settings.linuxIntegration.remove')}
                    </Button>
                  )}
                </div>
              </SettingAnchor>
            </SectionCard>
          )}

          {/* 诊断 */}
          {showSection('troubleshooting') && (
            <SectionCard
              id="settings-section-troubleshooting"
              sectionId="troubleshooting"
              icon={<ScrollText className="h-[18px] w-[18px]" />}
              title={t('settings.troubleshooting')}
              desc={t('settings.descLogs')}
              highlight={highlightedSectionId === 'troubleshooting'}
              query={trimmedQuery}
            >
              <SettingAnchor
                id="logs"
                searchHit={isSearching && matchedSettingIds.has('logs')}
                highlight={highlightedSettingId === 'logs'}
                className="-m-1.5 p-1.5"
              >
                <div className="flex items-center justify-between gap-4">
                  <p className="max-w-[420px] text-xs leading-relaxed text-muted-foreground">
                    {t('settings.logsDescription', {
                      days: LOG_RETENTION_DAYS,
                      size: LOG_FILE_MAX_SIZE_MB,
                    })}
                  </p>
                  <Button
                    variant="outline"
                    size="sm"
                    onClick={() => setLogDialogOpen(true)}
                    className="no-drag shrink-0 cursor-pointer"
                  >
                    <ScrollText className="h-4 w-4" />
                    {t('settings.viewLogs')}
                  </Button>
                </div>
              </SettingAnchor>
            </SectionCard>
          )}

          {/* 历史记录保留时长 */}
          {showSection('history') && (
            <SectionCard
              id="settings-section-history"
              sectionId="history"
              icon={<History className="h-[18px] w-[18px]" />}
              title={t('settings.history.title')}
              desc={t('settings.history.desc')}
              highlight={highlightedSectionId === 'history'}
              query={trimmedQuery}
            >
              <SettingAnchor
                id="historyRetention"
                searchHit={isSearching && matchedSettingIds.has('historyRetention')}
                highlight={highlightedSettingId === 'historyRetention'}
                className="-m-1.5 p-1.5"
              >
                {(() => {
                  const retentionDays = normalizeHistoryConfig(config.history).retentionDays
                  const isPreset = isHistoryRetentionPreset(retentionDays)
                  const selectValue =
                    customRetentionActive || !isPreset
                      ? CUSTOM_RETENTION_SELECT_VALUE
                      : String(retentionDays)
                  const scopes = [
                    {
                      key: 'voice',
                      icon: Mic,
                      label: t('settings.history.scopeVoice'),
                      tone: 'text-primary',
                    },
                    {
                      key: 'translate',
                      icon: Languages,
                      label: t('settings.history.scopeTranslate'),
                      tone: 'text-tool-translate',
                    },
                    {
                      key: 'polish',
                      icon: Sparkles,
                      label: t('settings.history.scopePolish'),
                      tone: 'text-tool-polish',
                    },
                    {
                      key: 'explain',
                      icon: BookOpen,
                      label: t('settings.history.scopeExplain'),
                      tone: 'text-tool-explain',
                    },
                  ]
                  return (
                    <div className="space-y-4">
                      <div className="flex flex-wrap items-center gap-1.5">
                        {scopes.map(({ key, icon: ScopeIcon, label, tone }) => (
                          <span
                            key={key}
                            className="inline-flex items-center gap-1.5 rounded-md bg-secondary px-2.5 py-1 text-[11.5px] font-medium text-foreground/85"
                          >
                            <ScopeIcon className={cn('h-3.5 w-3.5', tone)} />
                            {label}
                          </span>
                        ))}
                      </div>

                      <div className="space-y-2.5">
                        <div className="flex flex-wrap items-center justify-between gap-3">
                          <Label
                            htmlFor="history-retention-days"
                            className="text-xs font-medium text-foreground"
                          >
                            {t('settings.history.retentionLabel')}
                          </Label>
                          <Select
                            value={selectValue}
                            disabled={isConfigLoading}
                            onValueChange={(value) => {
                              if (value === CUSTOM_RETENTION_SELECT_VALUE) {
                                const initialCustom =
                                  retentionDays > 0 ? retentionDays : DEFAULT_HISTORY_RETENTION_DAYS
                                setCustomRetentionActive(true)
                                setCustomRetentionDraft(String(initialCustom))
                                setCustomRetentionError(false)
                                return
                              }
                              const parsed = Number.parseInt(value, 10)
                              if (
                                !Number.isFinite(parsed) ||
                                parsed < 0 ||
                                parsed > MAX_HISTORY_RETENTION_DAYS
                              ) {
                                return
                              }
                              setCustomRetentionActive(false)
                              setCustomRetentionDraft('')
                              setCustomRetentionError(false)
                              setConfig((prev) => ({
                                ...prev,
                                history: { retentionDays: normalizeHistoryRetentionDays(parsed) },
                              }))
                            }}
                          >
                            <SelectTrigger
                              id="history-retention-days"
                              className="no-drag h-9 w-[176px]"
                            >
                              <SelectValue />
                            </SelectTrigger>
                            <SelectContent>
                              <SelectItem value="7">{t('settings.history.days7')}</SelectItem>
                              <SelectItem value="14">{t('settings.history.days14')}</SelectItem>
                              <SelectItem value="30">{t('settings.history.days30')}</SelectItem>
                              <SelectItem value="90">{t('settings.history.days90')}</SelectItem>
                              <SelectItem value="180">{t('settings.history.days180')}</SelectItem>
                              <SelectItem value="365">{t('settings.history.days365')}</SelectItem>
                              <SelectItem value="0">{t('settings.history.forever')}</SelectItem>
                              <SelectItem value={CUSTOM_RETENTION_SELECT_VALUE}>
                                {t('settings.history.customOption')}
                              </SelectItem>
                            </SelectContent>
                          </Select>
                        </div>
                        <p className="text-xs leading-relaxed text-muted-foreground">
                          {t('settings.history.retentionHelp')}
                        </p>
                      </div>

                      {selectValue === CUSTOM_RETENTION_SELECT_VALUE && (
                        <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border bg-secondary/35 px-3.5 py-2.5">
                          <Label
                            htmlFor="history-retention-custom-days"
                            className="text-xs font-medium text-foreground"
                          >
                            {t('settings.history.customOption')}
                          </Label>
                          <div className="flex items-center gap-2">
                            <Input
                              id="history-retention-custom-days"
                              type="number"
                              min={1}
                              max={MAX_HISTORY_RETENTION_DAYS}
                              step={1}
                              inputMode="numeric"
                              disabled={isConfigLoading}
                              className="no-drag h-8 w-24 text-right tabular-nums"
                              value={customRetentionDraft}
                              onChange={(event) => {
                                const raw = event.target.value
                                setCustomRetentionDraft(raw)
                                const trimmed = raw.trim()
                                if (!/^\d+$/.test(trimmed)) {
                                  setCustomRetentionError(true)
                                  return
                                }
                                const parsed = Number.parseInt(trimmed, 10)
                                if (
                                  !Number.isFinite(parsed) ||
                                  parsed < 1 ||
                                  parsed > MAX_HISTORY_RETENTION_DAYS
                                ) {
                                  setCustomRetentionError(true)
                                  return
                                }
                                setCustomRetentionError(false)
                                setConfig((prev) => ({
                                  ...prev,
                                  history: { retentionDays: parsed },
                                }))
                              }}
                              onKeyDown={(event) => {
                                if (event.key === 'Enter') {
                                  event.currentTarget.blur()
                                }
                              }}
                              onBlur={() => {
                                const trimmed = customRetentionDraft.trim()
                                const parsed = /^\d+$/.test(trimmed)
                                  ? Number.parseInt(trimmed, 10)
                                  : NaN
                                if (
                                  !Number.isFinite(parsed) ||
                                  parsed < 1 ||
                                  parsed > MAX_HISTORY_RETENTION_DAYS
                                ) {
                                  const fallback =
                                    retentionDays > 0
                                      ? retentionDays
                                      : DEFAULT_HISTORY_RETENTION_DAYS
                                  setCustomRetentionDraft(String(fallback))
                                  setCustomRetentionError(false)
                                }
                              }}
                            />
                            <span className="text-xs text-muted-foreground">
                              {t('settings.history.customUnit')}
                            </span>
                          </div>
                          {customRetentionError && (
                            <p className="w-full text-xs text-destructive">
                              {t('settings.history.customInvalid', {
                                max: MAX_HISTORY_RETENTION_DAYS,
                              })}
                            </p>
                          )}
                        </div>
                      )}
                    </div>
                  )
                })()}
              </SettingAnchor>
            </SectionCard>
          )}

          {/* 存储位置 */}
          {showSection('storage') && (
            <SectionCard
              id="settings-section-storage"
              sectionId="storage"
              icon={<HardDrive className="h-[18px] w-[18px]" />}
              title={t('settings.storage.title')}
              desc={t('settings.storage.desc')}
              highlight={highlightedSectionId === 'storage'}
              query={trimmedQuery}
            >
              <SettingAnchor
                id="storageLocation"
                searchHit={isSearching && matchedSettingIds.has('storageLocation')}
                highlight={highlightedSettingId === 'storageLocation'}
                className="space-y-3"
              >
                <div className="flex items-center justify-between gap-4">
                  <div className="min-w-0">
                    <p className="text-xs text-muted-foreground">{t('settings.storage.current')}</p>
                    <p className="mt-0.5 break-all font-mono text-xs text-foreground">
                      {storageStatus?.root ?? '…'}
                    </p>
                    {storageStatus ? (
                      <p className="mt-1 text-[11px] text-muted-foreground">
                        {t(storageKindLabelKey(storageStatus.kind))}
                      </p>
                    ) : null}
                  </div>
                  <Button
                    variant="outline"
                    size="sm"
                    onClick={() => void handleSwitchStorage()}
                    disabled={!storageStatus || storageBusy}
                    className="no-drag shrink-0 cursor-pointer"
                  >
                    {storageBusy ? (
                      <RefreshCw className="h-4 w-4 animate-spin" />
                    ) : (
                      <HardDrive className="h-4 w-4" />
                    )}
                    {storageBusy
                      ? t('settings.storage.pending')
                      : t(storageSwitchLabelKey(storageStatus?.target ?? 'portable'))}
                  </Button>
                </div>
                {storageMessage ? (
                  <p
                    className={cn(
                      'text-xs leading-relaxed',
                      storageMessage.type === 'error' ? 'text-destructive' : 'text-success',
                    )}
                  >
                    {storageMessage.text}
                  </p>
                ) : null}
              </SettingAnchor>
            </SectionCard>
          )}

          <LogViewerDialog open={logDialogOpen} onOpenChange={setLogDialogOpen} />
          <ChangelogDialog open={changelogOpen} onOpenChange={setChangelogOpen} />
        </div>

        {/* 右侧栏（断点同上：主窗 1100px 下必须走 lg 才可见；top 避开吸顶导航条） */}
        <aside className="hidden lg:block">
          <div className="sticky top-[104px] flex flex-col gap-4">
            {/* 自动保存状态 */}
            <div
              className={cn(
                'flex items-center gap-2.5 rounded-xl border px-4 py-3 text-[13px] font-semibold shadow-sm',
                saveStatus?.state === 'error' || saveStatus?.state === 'invalid'
                  ? 'border-destructive/30 bg-destructive/10 text-destructive'
                  : saveStatus?.state === 'saving'
                    ? 'bg-secondary text-muted-foreground'
                    : 'border-success/30 bg-success/10 text-success',
              )}
              data-testid="save-status-card"
            >
              {saveStatus?.state === 'saving' ? (
                <>
                  <span className="h-4 w-4 animate-spin rounded-full border-2 border-current border-t-transparent" />
                  {t('settings.autoSave.saving')}
                </>
              ) : saveStatus?.state === 'error' || saveStatus?.state === 'invalid' ? (
                <>
                  <XCircle className="h-[17px] w-[17px]" />
                  {saveStatus.message}
                </>
              ) : (
                <>
                  <CheckCircle2 className="h-[17px] w-[17px]" />
                  {t('settings.autoSave.saved')}
                </>
              )}
            </div>

            {/* 连接状态 */}
            <div className="rounded-xl border bg-card p-4 shadow-sm">
              <p className="mb-1 flex items-center gap-2 text-[11px] font-semibold uppercase tracking-[0.05em] text-muted-foreground">
                <Activity className="h-3.5 w-3.5" />
                {t('settings.connectionTitle')}
              </p>
              <HealthItem
                on={asrHealthReady}
                title={t('settings.health.asr')}
                status={asrHealthStatus}
              />
              <HealthItem
                on={canTestRefine}
                title={t('settings.health.refine')}
                status={
                  canTestRefine ? t('settings.health.refineOn') : t('settings.health.refineOff')
                }
              />
              <HealthItem
                on={translationActive}
                title={t('settings.health.translation')}
                status={
                  translationActive
                    ? `${translationModes} → ${targetLanguageLabel}`
                    : t('settings.health.translationOff')
                }
              />
            </div>

            {/* 关于 */}
            <div className="rounded-xl border bg-card p-4 shadow-sm">
              <p className="mb-2.5 flex items-center gap-2 text-[11px] font-semibold uppercase tracking-[0.05em] text-muted-foreground">
                <Info className="h-3.5 w-3.5" />
                {t('settings.about')}
              </p>
              <div className="text-[13px] font-semibold text-foreground">
                {t('settings.version', { version: __APP_VERSION__ })}
              </div>
              {updateInfo?.hasUpdate ? (
                <p className="mt-1 text-xs font-medium text-success">
                  {t('settings.hasUpdate', { version: updateInfo.latestVersion })}
                </p>
              ) : updateInfo?.hasUpdate === false && !updateInfo.error ? (
                <p className="mt-1 text-xs text-muted-foreground">{t('settings.noUpdate')}</p>
              ) : updateInfo?.error ? (
                <p className="mt-1 text-xs text-destructive">{t('settings.updateError')}</p>
              ) : (
                <p className="mt-1 text-xs text-muted-foreground">{t('settings.aboutHint')}</p>
              )}
              {updateInfo?.hasUpdate ? (
                <Button
                  size="sm"
                  onClick={handleOpenRelease}
                  className="no-drag mt-3 w-full cursor-pointer"
                >
                  {t('settings.downloadUpdate')}
                </Button>
              ) : (
                <Button
                  variant="outline"
                  size="sm"
                  onClick={handleCheckUpdate}
                  disabled={checkingUpdate}
                  className="no-drag mt-3 w-full cursor-pointer"
                >
                  <RefreshCw className={cn('h-4 w-4', checkingUpdate && 'animate-spin')} />
                  {checkingUpdate ? t('settings.checkingUpdate') : t('settings.checkUpdate')}
                </Button>
              )}
              <Button
                variant="ghost"
                size="sm"
                onClick={() => setChangelogOpen(true)}
                className="no-drag mt-2 w-full cursor-pointer text-xs text-muted-foreground hover:text-foreground"
              >
                <ScrollText className="mr-1.5 h-3.5 w-3.5" />
                {t('changelog.view')}
              </Button>
            </div>
          </div>
        </aside>
      </div>
    </div>
  )
}

function HealthItem({ on, title, status }: { on: boolean; title: string; status: string }) {
  return (
    <div className="flex items-center gap-2.5 border-b py-2.5 last:border-b-0">
      <span
        className={cn(
          'h-2.5 w-2.5 shrink-0 rounded-full',
          on ? 'bg-success ring-3 ring-success/20' : 'bg-muted-foreground/40',
        )}
      />
      <div>
        <div className="text-[12.5px] font-semibold text-foreground">{title}</div>
        <div className="text-[11px] text-muted-foreground">{status}</div>
      </div>
    </div>
  )
}
