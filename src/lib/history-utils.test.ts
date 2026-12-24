import { describe, expect, it } from 'vitest'
import type { ActionHistoryItem } from '@/shared/types'
import {
  filterAndSortActionHistory,
  formatTargetLanguageLabel,
  isHistoryConfigDirty,
  isHistoryRetentionPreset,
  normalizeHistoryConfig,
  normalizeHistoryRetentionDays,
  normalizeMainRoute,
} from './history-utils'

describe('history-utils', () => {
  it('normalizes retention days consistently with Rust config', () => {
    expect(normalizeHistoryRetentionDays(0)).toBe(0)
    expect(normalizeHistoryRetentionDays(7)).toBe(7)
    expect(normalizeHistoryRetentionDays(30)).toBe(30)
    expect(normalizeHistoryRetentionDays(90)).toBe(90)
    expect(normalizeHistoryRetentionDays(3650)).toBe(3650)
    expect(normalizeHistoryRetentionDays(3651)).toBe(90)
    expect(normalizeHistoryRetentionDays(-1)).toBe(90)
    expect(normalizeHistoryRetentionDays(1.5)).toBe(90)
    expect(normalizeHistoryRetentionDays('30')).toBe(90)
    expect(normalizeHistoryRetentionDays(null)).toBe(90)
    expect(normalizeHistoryRetentionDays(undefined)).toBe(90)

    expect(normalizeHistoryConfig(undefined)).toEqual({ retentionDays: 90 })
    expect(normalizeHistoryConfig({ retentionDays: 0 })).toEqual({ retentionDays: 0 })
    expect(isHistoryConfigDirty({ retentionDays: 30 }, { retentionDays: 90 })).toBe(true)
    expect(isHistoryConfigDirty({ retentionDays: 0 }, { retentionDays: 0 })).toBe(false)
    expect(isHistoryConfigDirty(undefined, { retentionDays: 90 })).toBe(false)
    expect(isHistoryRetentionPreset(0)).toBe(true)
    expect(isHistoryRetentionPreset(7)).toBe(true)
    expect(isHistoryRetentionPreset(14)).toBe(true)
    expect(isHistoryRetentionPreset(90)).toBe(true)
    expect(isHistoryRetentionPreset(365)).toBe(true)
    expect(isHistoryRetentionPreset(45)).toBe(false)
  })

  it('normalizes main window routes across all four history pages', () => {
    expect(normalizeMainRoute('')).toBe('/home')
    expect(normalizeMainRoute('/')).toBe('/home')
    expect(normalizeMainRoute('/home')).toBe('/home')
    expect(normalizeMainRoute('/settings')).toBe('/settings')
    expect(normalizeMainRoute('/history')).toBe('/history')
    expect(normalizeMainRoute('/history/voice')).toBe('/history')
    expect(normalizeMainRoute('/history/translate')).toBe('/history/translate')
    expect(normalizeMainRoute('/history/polish')).toBe('/history/polish')
    expect(normalizeMainRoute('/history/explain')).toBe('/history/explain')
    expect(normalizeMainRoute('/history/translate/')).toBe('/history/translate')
    expect(normalizeMainRoute('/settings?tab=history')).toBe('/settings')
    expect(normalizeMainRoute('/unknown')).toBe('/home')
  })

  it('formats target language labels cleanly in zh and en', () => {
    expect(formatTargetLanguageLabel('chinese', 'zh-CN')).toBe('中文')
    expect(formatTargetLanguageLabel('Chinese', 'zh-CN')).toBe('中文')
    expect(formatTargetLanguageLabel('chinese', 'en-US')).toBe('Chinese')
    expect(formatTargetLanguageLabel('english', 'zh-CN')).toBe('English')
    expect(formatTargetLanguageLabel('japanese', 'zh-CN')).toBe('日本語')
    expect(formatTargetLanguageLabel('custom-lang', 'zh-CN')).toBe('custom-lang')
    expect(formatTargetLanguageLabel('', 'zh-CN')).toBe('')
  })

  it('filters by original or result and sorts action history items', () => {
    const items: ActionHistoryItem[] = [
      {
        id: '1',
        kind: 'translate',
        timestamp: 100,
        original: 'Good morning',
        result: '早上好',
        targetLanguage: 'chinese',
      },
      {
        id: '2',
        kind: 'translate',
        timestamp: 300,
        original: 'See you tomorrow',
        result: '明天见',
        targetLanguage: 'chinese',
      },
      {
        id: '3',
        kind: 'translate',
        timestamp: 200,
        original: 'Thank you very much',
        result: '非常感谢',
        targetLanguage: 'chinese',
      },
    ]

    expect(filterAndSortActionHistory(items, '', 'newest').map((i) => i.id)).toEqual([
      '2',
      '3',
      '1',
    ])
    expect(filterAndSortActionHistory(items, '', 'oldest').map((i) => i.id)).toEqual([
      '1',
      '3',
      '2',
    ])
    expect(filterAndSortActionHistory(items, 'MORNING', 'newest').map((i) => i.id)).toEqual(['1'])
    expect(filterAndSortActionHistory(items, '明天', 'newest').map((i) => i.id)).toEqual(['2'])
  })
})
