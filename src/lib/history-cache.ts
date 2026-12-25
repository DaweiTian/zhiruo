import type { ActionHistoryItem, ActionHistoryKind, HistoryItem } from '@/shared/types'

export type ActionHistorySnapshot = {
  items: ActionHistoryItem[]
}

export type VoiceHistorySnapshot = {
  items: HistoryItem[]
}

let voiceCache: VoiceHistorySnapshot | null = null
const actionCache = new Map<ActionHistoryKind, ActionHistorySnapshot>()
let cachedRetentionDays: number | null = null
let prefetchStarted = false

export function getCachedVoiceHistory(): VoiceHistorySnapshot | null {
  return voiceCache
}

export function setCachedVoiceHistory(items: HistoryItem[], retentionDays?: number): void {
  voiceCache = { items }
  if (typeof retentionDays === 'number') {
    cachedRetentionDays = retentionDays
  }
}

export function getCachedActionHistory(kind: ActionHistoryKind): ActionHistorySnapshot | null {
  return actionCache.get(kind) ?? null
}

export function setCachedActionHistory(
  kind: ActionHistoryKind,
  items: ActionHistoryItem[],
  retentionDays?: number,
): void {
  actionCache.set(kind, { items })
  if (typeof retentionDays === 'number') {
    cachedRetentionDays = retentionDays
  }
}

export function getCachedRetentionDays(): number | null {
  return cachedRetentionDays
}

export function setCachedRetentionDays(days: number): void {
  cachedRetentionDays = days
}

export function clearCachedVoiceHistory(): void {
  voiceCache = { items: [] }
}

export function clearCachedActionHistory(kind: ActionHistoryKind): void {
  actionCache.set(kind, { items: [] })
}

/** 收到全量历史更新（如保留天数变更）时清除其余类别的旧快照，避免切页时闪现刚被清理的过期记录。 */
export function invalidateOtherHistoryCaches(keep?: ActionHistoryKind | 'voice'): void {
  if (keep !== 'voice') {
    voiceCache = null
  }
  for (const kind of ['translate', 'polish', 'explain'] as const) {
    if (keep !== kind) {
      actionCache.delete(kind)
    }
  }
}

/** 首次进入历史页后静默预热其余历史类别，让侧边栏四类历史切换首帧 0ms 呈现。 */
export async function prefetchRemainingHistoryCaches(
  exclude?: ActionHistoryKind | 'voice',
): Promise<void> {
  if (prefetchStarted) return
  prefetchStarted = true

  const tasks: Promise<unknown>[] = []
  if (exclude !== 'voice' && !voiceCache && window.electronAPI?.getHistory) {
    tasks.push(
      window.electronAPI
        .getHistory()
        .then((items) => {
          if (!voiceCache) setCachedVoiceHistory(items)
        })
        .catch(() => {}),
    )
  }
  const kinds: ActionHistoryKind[] = ['translate', 'polish', 'explain']
  for (const kind of kinds) {
    if (exclude !== kind && !actionCache.has(kind) && window.electronAPI?.getActionHistory) {
      tasks.push(
        window.electronAPI
          .getActionHistory(kind)
          .then((items) => {
            if (!actionCache.has(kind)) setCachedActionHistory(kind, items)
          })
          .catch(() => {}),
      )
    }
  }
  if (cachedRetentionDays === null && window.electronAPI?.getConfig) {
    tasks.push(
      window.electronAPI
        .getConfig()
        .then((config) => {
          const days = config?.history?.retentionDays
          if (typeof days === 'number' && cachedRetentionDays === null) {
            cachedRetentionDays = days
          }
        })
        .catch(() => {}),
    )
  }
  await Promise.all(tasks)
}

/** 仅用于单元测试隔离模块态。 */
export function resetHistoryCache(): void {
  voiceCache = null
  actionCache.clear()
  cachedRetentionDays = null
  prefetchStarted = false
}
