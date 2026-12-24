import {
  DEFAULT_HISTORY_RETENTION_DAYS,
  HISTORY_RETENTION_PRESET_DAYS,
  MAX_HISTORY_RETENTION_DAYS,
} from '@/shared/constants'
import type { ActionHistoryItem, HistoryConfig } from '@/shared/types'

export const CUSTOM_RETENTION_SELECT_VALUE = 'custom'

/** 判断当前天数是否命中界面预设选项（`0` 永久保留或 `HISTORY_RETENTION_PRESET_DAYS`）。 */
export function isHistoryRetentionPreset(days: number): boolean {
  return days === 0 || (HISTORY_RETENTION_PRESET_DAYS as readonly number[]).includes(days)
}

/**
 * 归一化历史保留天数（与 Rust `config::normalize_history_retention_days` 同口径）：
 * - `0` = 永久保留
 * - `1..=3650` = 保留最近 N 天
 * - 其余（负数 / 小数 / 非数字 / 超上限 / 缺省）退回默认 `90` 天
 */
export function normalizeHistoryRetentionDays(raw: unknown): number {
  if (typeof raw !== 'number' || !Number.isInteger(raw)) {
    return DEFAULT_HISTORY_RETENTION_DAYS
  }
  if (raw === 0) return 0
  if (raw >= 1 && raw <= MAX_HISTORY_RETENTION_DAYS) return raw
  return DEFAULT_HISTORY_RETENTION_DAYS
}

export function normalizeHistoryConfig(raw?: Partial<HistoryConfig> | null): HistoryConfig {
  return {
    retentionDays: normalizeHistoryRetentionDays(raw?.retentionDays),
  }
}

export function isHistoryConfigDirty(
  current?: Partial<HistoryConfig> | null,
  original?: Partial<HistoryConfig> | null,
): boolean {
  return (
    normalizeHistoryConfig(current).retentionDays !== normalizeHistoryConfig(original).retentionDays
  )
}

/**
 * 归一化主窗口路由：支持 `/history/voice` 与 `/history` 等价归一为 `/history`，
 * 其余已知路由原样返回，未知路径回退 `/home`。
 */
export function normalizeMainRoute(rawHash: string): string {
  const cleaned = (rawHash || '').trim().split('?')[0].replace(/\/+$/, '')
  if (!cleaned || cleaned === '/home') return '/home'
  if (cleaned === '/settings') return '/settings'
  if (cleaned === '/history' || cleaned === '/history/voice') return '/history'
  if (cleaned === '/history/translate') return '/history/translate'
  if (cleaned === '/history/polish') return '/history/polish'
  if (cleaned === '/history/explain') return '/history/explain'
  return '/home'
}

const TARGET_LANGUAGE_LABELS: Record<string, { zh: string; en: string }> = {
  english: { zh: 'English', en: 'English' },
  en: { zh: 'English', en: 'English' },
  chinese: { zh: '中文', en: 'Chinese' },
  zh: { zh: '中文', en: 'Chinese' },
  'zh-cn': { zh: '中文', en: 'Chinese' },
  中文: { zh: '中文', en: 'Chinese' },
  japanese: { zh: '日本語', en: 'Japanese' },
  ja: { zh: '日本語', en: 'Japanese' },
  korean: { zh: '한국어', en: 'Korean' },
  ko: { zh: '한국어', en: 'Korean' },
  french: { zh: '法语', en: 'French' },
  fr: { zh: '法语', en: 'French' },
  german: { zh: '德语', en: 'German' },
  de: { zh: '德语', en: 'German' },
  spanish: { zh: '西班牙语', en: 'Spanish' },
  es: { zh: '西班牙语', en: 'Spanish' },
  portuguese: { zh: '葡萄牙语', en: 'Portuguese' },
  pt: { zh: '葡萄牙语', en: 'Portuguese' },
  russian: { zh: '俄语', en: 'Russian' },
  ru: { zh: '俄语', en: 'Russian' },
  arabic: { zh: '阿拉伯语', en: 'Arabic' },
  ar: { zh: '阿拉伯语', en: 'Arabic' },
}

/** 将存储的目标语言值（如 `chinese` / `Chinese` / `中文`）格式化为界面可读标签。 */
export function formatTargetLanguageLabel(raw: string | undefined, uiLanguage: string): string {
  const trimmed = (raw ?? '').trim()
  if (!trimmed) return ''
  const mapped = TARGET_LANGUAGE_LABELS[trimmed.toLowerCase()]
  if (mapped) {
    return uiLanguage.toLowerCase().startsWith('zh') ? mapped.zh : mapped.en
  }
  return trimmed
}

/** 搜索（同时匹配原文与结果）+ 时间排序。 */
export function filterAndSortActionHistory(
  items: readonly ActionHistoryItem[],
  query: string,
  sortOrder: 'newest' | 'oldest',
): ActionHistoryItem[] {
  const normalized = query.trim().toLowerCase()
  const filtered = normalized
    ? items.filter(
        (item) =>
          item.original.toLowerCase().includes(normalized) ||
          item.result.toLowerCase().includes(normalized) ||
          (item.targetLanguage ?? '').toLowerCase().includes(normalized),
      )
    : [...items]
  return filtered.sort((a, b) =>
    sortOrder === 'newest' ? b.timestamp - a.timestamp : a.timestamp - b.timestamp,
  )
}
