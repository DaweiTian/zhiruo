import { beforeEach, describe, expect, it } from 'vitest'
import type { ActionHistoryItem, HistoryItem } from '@/shared/types'
import {
  clearCachedActionHistory,
  clearCachedVoiceHistory,
  getCachedActionHistory,
  getCachedRetentionDays,
  getCachedVoiceHistory,
  invalidateOtherHistoryCaches,
  resetHistoryCache,
  setCachedActionHistory,
  setCachedRetentionDays,
  setCachedVoiceHistory,
} from './history-cache'

const sampleVoice: HistoryItem = {
  id: 'v1',
  timestamp: 1_700_000_000_000,
  text: '测试语音听写',
  duration: 1200,
}

const sampleAction = (id: string, kind: ActionHistoryItem['kind']): ActionHistoryItem => ({
  id,
  kind,
  timestamp: 1_700_000_000_000,
  original: 'hello',
  result: '你好',
})

describe('history-cache', () => {
  beforeEach(() => {
    resetHistoryCache()
  })

  it('stores and retrieves voice and per-kind action snapshots independently', () => {
    expect(getCachedVoiceHistory()).toBeNull()
    expect(getCachedActionHistory('translate')).toBeNull()

    setCachedVoiceHistory([sampleVoice], 30)
    setCachedActionHistory('translate', [sampleAction('t1', 'translate')], 30)
    setCachedActionHistory('polish', [sampleAction('p1', 'polish')])

    expect(getCachedVoiceHistory()?.items).toHaveLength(1)
    expect(getCachedActionHistory('translate')?.items[0]?.id).toBe('t1')
    expect(getCachedActionHistory('polish')?.items[0]?.id).toBe('p1')
    expect(getCachedActionHistory('explain')).toBeNull()
    expect(getCachedRetentionDays()).toBe(30)
  })

  it('updates and clears snapshots without wiping other categories', () => {
    setCachedVoiceHistory([sampleVoice])
    setCachedActionHistory('translate', [sampleAction('t1', 'translate')])
    setCachedActionHistory('explain', [sampleAction('e1', 'explain')])
    setCachedRetentionDays(90)

    clearCachedActionHistory('translate')
    clearCachedVoiceHistory()

    expect(getCachedVoiceHistory()?.items).toEqual([])
    expect(getCachedActionHistory('translate')?.items).toEqual([])
    expect(getCachedActionHistory('explain')?.items[0]?.id).toBe('e1')
    expect(getCachedRetentionDays()).toBe(90)
  })

  it('invalidates other history caches while preserving the active one', () => {
    setCachedVoiceHistory([sampleVoice])
    setCachedActionHistory('translate', [sampleAction('t1', 'translate')])
    setCachedActionHistory('polish', [sampleAction('p1', 'polish')])
    setCachedActionHistory('explain', [sampleAction('e1', 'explain')])

    invalidateOtherHistoryCaches('polish')
    expect(getCachedActionHistory('polish')?.items).toHaveLength(1)
    expect(getCachedVoiceHistory()).toBeNull()
    expect(getCachedActionHistory('translate')).toBeNull()
    expect(getCachedActionHistory('explain')).toBeNull()
  })
})
