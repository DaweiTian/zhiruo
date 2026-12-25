import * as React from 'react'
import { Check, Copy, Trash2, Mic, Search, SlidersHorizontal, Clock, Type } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { toast } from 'sonner'
import { Input } from '@/components/ui/input'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import { DEFAULT_HISTORY_RETENTION_DAYS } from '@/shared/constants'
import { getLocale } from '@/shared/i18n'
import { normalizeHistoryConfig } from '@/lib/history-utils'
import {
  clearCachedVoiceHistory,
  getCachedRetentionDays,
  getCachedVoiceHistory,
  invalidateOtherHistoryCaches,
  prefetchRemainingHistoryCaches,
  setCachedRetentionDays,
  setCachedVoiceHistory,
} from '@/lib/history-cache'
import { cn } from '@/lib/utils'
import { useVirtualList } from '@/lib/useVirtualList'
import { VoiceWave } from '@/components/VoiceWave'
import { countCharacters, type HistoryItem } from '@/lib/stats'

interface DayGroup {
  label: string
  weekday: string
  items: HistoryItem[]
}

/** 扁平行模型：按天分组展开成 `[groupHeader, ...rows]`，供虚拟窗口切片。
 *  条目行的 `padBottom`：组内条目间 8px（原 `gap-2`）；组内末条与列表末条
 *  不带 pb，组间距 20px 由非首组 header 的 `pt-5`（原 `gap-5`）单独承担。 */
type FlatRow =
  | { kind: 'header'; key: string; label: string; weekday: string; count: number; first: boolean }
  | { kind: 'item'; key: string; item: HistoryItem; padBottom: boolean }

/** 估高（测量前的回退）：分组头 / 条目行两档，实测后由 useVirtualList 修正。 */
const HEADER_ROW_ESTIMATE = 50
const ITEM_ROW_ESTIMATE = 116

export default function HistoryPage() {
  const { t, i18n } = useTranslation()
  const initialCache = React.useRef(getCachedVoiceHistory()).current
  const [searchQuery, setSearchQuery] = React.useState('')
  const [sortOrder, setSortOrder] = React.useState<'newest' | 'oldest'>('newest')
  const [items, setItems] = React.useState<HistoryItem[]>(() => initialCache?.items ?? [])
  const [loading, setLoading] = React.useState<boolean>(() => initialCache === null)
  const [selectedId, setSelectedId] = React.useState<string | null>(
    () => initialCache?.items[0]?.id ?? null,
  )
  const [retentionDays, setRetentionDays] = React.useState<number>(
    () => getCachedRetentionDays() ?? DEFAULT_HISTORY_RETENTION_DAYS,
  )
  const [copiedDetailId, setCopiedDetailId] = React.useState<string | null>(null)
  const copiedTimerRef = React.useRef<number | null>(null)
  const listRef = React.useRef<HTMLDivElement>(null)

  const locale = getLocale(i18n.language)
  const numberFormatter = React.useMemo(() => new Intl.NumberFormat(locale), [locale])
  const formatNumber = React.useCallback(
    (value: number) => numberFormatter.format(value),
    [numberFormatter],
  )

  const formatTime = React.useCallback(
    (timestamp: number) =>
      new Intl.DateTimeFormat(locale, { hour: '2-digit', minute: '2-digit' }).format(
        new Date(timestamp),
      ),
    [locale],
  )

  const weekdayFormatter = React.useMemo(
    () => new Intl.DateTimeFormat(locale, { weekday: 'short' }),
    [locale],
  )
  const formatWeekday = React.useCallback(
    (timestamp: number) => weekdayFormatter.format(new Date(timestamp)),
    [weekdayFormatter],
  )

  const formatDateGroup = React.useCallback(
    (timestamp: number) => {
      const date = new Date(timestamp)
      const now = new Date()
      const today = new Date(now.getFullYear(), now.getMonth(), now.getDate())
      const yesterday = new Date(today)
      yesterday.setDate(yesterday.getDate() - 1)
      const itemDate = new Date(date.getFullYear(), date.getMonth(), date.getDate())

      if (itemDate.getTime() === today.getTime()) return t('history.today')
      if (itemDate.getTime() === yesterday.getTime()) return t('history.yesterday')

      return new Intl.DateTimeFormat(locale, {
        month: 'short',
        day: 'numeric',
        year: itemDate.getFullYear() !== now.getFullYear() ? 'numeric' : undefined,
      }).format(date)
    },
    [locale, t],
  )

  // 请求序守卫：并发 reload（转写事件触发）时旧响应不得覆盖新数据
  const loadSeqRef = React.useRef(0)

  const loadHistory = React.useCallback(
    async (silent = false) => {
      const seq = ++loadSeqRef.current
      try {
        if (!silent && !getCachedVoiceHistory()) setLoading(true)
        const [data, config] = await Promise.all([
          window.electronAPI.getHistory(),
          window.electronAPI.getConfig().catch(() => null),
        ])
        if (seq !== loadSeqRef.current) return
        const nextRetentionDays = config
          ? normalizeHistoryConfig(config.history).retentionDays
          : undefined
        setItems(data)
        setSelectedId((prev) =>
          prev && data.some((item) => item.id === prev) ? prev : (data[0]?.id ?? null),
        )
        if (nextRetentionDays !== undefined) {
          setRetentionDays(nextRetentionDays)
        }
        setCachedVoiceHistory(data, nextRetentionDays)
      } catch (error) {
        console.error('Failed to load history:', error)
        if (!silent && seq === loadSeqRef.current) toast.error(t('history.loadFailed'))
      } finally {
        if (seq === loadSeqRef.current) setLoading(false)
      }
    },
    [t],
  )

  React.useLayoutEffect(() => {
    const scroller = listRef.current?.closest('.vk-scroll') as HTMLElement | null
    if (scroller) scroller.scrollTop = 0
  }, [])

  React.useEffect(() => {
    void loadHistory(initialCache !== null).then(() => {
      void prefetchRemainingHistoryCaches('voice')
    })
  }, [initialCache, loadHistory])

  // Refresh the list whenever a transcription completes or retention config updates.
  React.useEffect(() => {
    const unsubTranscription = window.electronAPI.onTranscription(() => {
      void loadHistory(true)
    })
    const unsubHistory = window.electronAPI.onHistoryUpdated?.(() => {
      invalidateOtherHistoryCaches('voice')
      void loadHistory(true)
    })
    const unsubConfig = window.electronAPI.onConfigUpdated((nextConfig) => {
      const days = normalizeHistoryConfig(nextConfig?.history).retentionDays
      setRetentionDays(days)
      setCachedRetentionDays(days)
      void loadHistory(true)
    })
    return () => {
      unsubTranscription()
      unsubHistory?.()
      unsubConfig()
    }
  }, [loadHistory])

  const filteredItems = React.useMemo(() => {
    const normalizedQuery = searchQuery.trim().toLowerCase()
    const filtered = normalizedQuery
      ? items.filter((item) => item.text.toLowerCase().includes(normalizedQuery))
      : [...items]

    return filtered.sort((a, b) =>
      sortOrder === 'newest' ? b.timestamp - a.timestamp : a.timestamp - b.timestamp,
    )
  }, [items, searchQuery, sortOrder])

  const groupedItems = React.useMemo<DayGroup[]>(() => {
    const groups: DayGroup[] = []
    const index = new Map<string, DayGroup>()
    filteredItems.forEach((item) => {
      const label = formatDateGroup(item.timestamp)
      let group = index.get(label)
      if (!group) {
        group = { label, weekday: formatWeekday(item.timestamp), items: [] }
        index.set(label, group)
        groups.push(group)
      }
      group.items.push(item)
    })
    return groups
  }, [filteredItems, formatDateGroup, formatWeekday])

  // 扁平行模型：按天分组展开为 [groupHeader, ...rows]，整表交给虚拟窗口。
  const flatRows = React.useMemo<FlatRow[]>(() => {
    const rows: FlatRow[] = []
    groupedItems.forEach((group) => {
      rows.push({
        kind: 'header',
        key: `h:${group.label}`,
        label: group.label,
        weekday: group.weekday,
        count: group.items.length,
        first: rows.length === 0,
      })
      group.items.forEach((item) => {
        rows.push({ kind: 'item', key: `i:${item.id}`, item, padBottom: true })
      })
    })
    for (let i = 0; i < rows.length; i += 1) {
      const row = rows[i]
      if (row.kind === 'item') {
        const next = rows[i + 1]
        row.padBottom = next !== undefined && next.kind === 'item'
      }
    }
    return rows
  }, [groupedItems])

  const virtualRows = React.useMemo(
    () =>
      flatRows.map((row) => ({
        key: row.key,
        estimate: row.kind === 'header' ? HEADER_ROW_ESTIMATE : ITEM_ROW_ESTIMATE,
      })),
    [flatRows],
  )

  const { visibleWindow, measureRef } = useVirtualList(virtualRows, listRef)
  const visibleRows = flatRows.slice(visibleWindow.start, visibleWindow.end)

  // 选中项始终跟随当前筛选结果：搜索后若原选中项被过滤掉，自动落到第一条匹配项。
  const selected = React.useMemo(() => {
    if (filteredItems.length === 0) return null
    const match = filteredItems.find((item) => item.id === selectedId)
    return match ?? filteredItems[0] ?? null
  }, [filteredItems, selectedId])

  const selectItem = React.useCallback((id: string) => {
    setSelectedId(id)
  }, [])

  const formatSecondsLabel = React.useCallback(
    (count: number) => t('time.seconds', { count, formattedCount: formatNumber(count) }),
    [formatNumber, t],
  )

  React.useEffect(() => {
    return () => {
      if (copiedTimerRef.current !== null) {
        window.clearTimeout(copiedTimerRef.current)
      }
    }
  }, [])

  const copyToClipboard = React.useCallback(
    async (text: string, markId?: string) => {
      try {
        if (window.electronAPI.copyText) {
          await window.electronAPI.copyText(text)
        } else {
          await navigator.clipboard.writeText(text)
        }
        if (markId) {
          setCopiedDetailId(markId)
          if (copiedTimerRef.current !== null) window.clearTimeout(copiedTimerRef.current)
          copiedTimerRef.current = window.setTimeout(() => setCopiedDetailId(null), 1600)
        }
        toast.success(t('history.copySuccess'))
      } catch {
        try {
          await navigator.clipboard.writeText(text)
          if (markId) {
            setCopiedDetailId(markId)
            if (copiedTimerRef.current !== null) window.clearTimeout(copiedTimerRef.current)
            copiedTimerRef.current = window.setTimeout(() => setCopiedDetailId(null), 1600)
          }
          toast.success(t('history.copySuccess'))
        } catch (error) {
          console.error('Failed to copy history text:', error)
          toast.error(t('history.copyFailed'))
        }
      }
    },
    [t],
  )

  // 破坏性操作统一走样式化确认框：此前清空用原生 window.confirm、单条删除
  // 却直接删，同一页面两套策略（0.19 审计）。
  const [confirmTarget, setConfirmTarget] = React.useState<
    { kind: 'delete'; item: HistoryItem } | { kind: 'clear' } | null
  >(null)

  const deleteItem = React.useCallback(
    async (id: string) => {
      try {
        await window.electronAPI.deleteHistoryItem(id)
        const nextList = items.filter((item) => item.id !== id)
        setItems(nextList)
        setCachedVoiceHistory(nextList)
        setSelectedId((prev) => {
          if (prev !== id) return prev
          if (nextList.length === 0) return null
          const oldIdx = items.findIndex((item) => item.id === id)
          const fallback = nextList[Math.min(Math.max(oldIdx, 0), nextList.length - 1)]
          return fallback?.id ?? null
        })
        toast.success(t('history.deleteSuccess'))
      } catch (error) {
        console.error('Failed to delete item:', error)
        toast.error(t('history.deleteFailed'))
      }
    },
    [items, t],
  )

  const clearAll = React.useCallback(async () => {
    try {
      await window.electronAPI.clearHistory()
      setItems([])
      setSelectedId(null)
      clearCachedVoiceHistory()
      toast.success(t('history.clearSuccess'))
    } catch (error) {
      console.error('Failed to clear history:', error)
      toast.error(t('history.clearFailed'))
    }
  }, [t])

  const requestDelete = React.useCallback((item: HistoryItem) => {
    setConfirmTarget({ kind: 'delete', item })
  }, [])

  const requestClear = React.useCallback(() => {
    setConfirmTarget({ kind: 'clear' })
  }, [])

  const confirmDestructive = React.useCallback(() => {
    const target = confirmTarget
    setConfirmTarget(null)
    if (!target) return
    if (target.kind === 'delete') void deleteItem(target.item.id)
    else void clearAll()
  }, [confirmTarget, clearAll, deleteItem])

  const recordCount = t('history.recordCount', {
    count: items.length,
    formattedCount: formatNumber(items.length),
  })

  return (
    <div className="mx-auto max-w-[1040px] px-8 py-7">
      {/* 页头 */}
      <div className="flex flex-wrap items-end justify-between gap-4">
        <div>
          <span className="inline-flex items-center gap-1.5 text-[11px] font-semibold tracking-[0.06em] text-primary">
            <Mic className="h-3 w-3" />
            {t('history.eyebrow')}
          </span>
          <h1 className="mt-2 font-display text-[27px] font-bold tracking-tight text-foreground">
            {t('history.title')}
          </h1>
          <p className="mt-2 flex flex-wrap items-center gap-2 text-sm text-muted-foreground">
            <span>
              {loading && items.length === 0
                ? t('history.loading')
                : items.length > 0
                  ? recordCount
                  : t('history.empty')}
            </span>
            <span className="h-1 w-1 rounded-full bg-muted-foreground/40" />
            <button
              type="button"
              onClick={() => {
                window.location.hash = '/settings'
              }}
              title={t('settings.history.openSettingsHint')}
              className="cursor-pointer text-muted-foreground/70 transition-colors hover:text-foreground hover:underline"
            >
              {retentionDays === 0
                ? t('history.autoSaveForever')
                : t('history.autoSaveLimit', {
                    count: retentionDays,
                    formattedCount: formatNumber(retentionDays),
                  })}
            </button>
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <div className="relative w-60">
            <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-muted-foreground" />
            <Input
              placeholder={t('history.searchPlaceholder')}
              className="h-9 pl-9"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
            />
          </div>
          <Select value={sortOrder} onValueChange={(v) => setSortOrder(v as 'newest' | 'oldest')}>
            <SelectTrigger className="h-9 w-[124px]">
              <div className="flex items-center gap-2">
                <SlidersHorizontal className="h-3.5 w-3.5 text-muted-foreground" />
                <SelectValue placeholder={t('history.sortPlaceholder')} />
              </div>
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="newest">{t('history.sortNewest')}</SelectItem>
              <SelectItem value="oldest">{t('history.sortOldest')}</SelectItem>
            </SelectContent>
          </Select>
          {items.length > 0 && (
            <Button
              variant="ghost"
              size="icon-sm"
              onClick={requestClear}
              title={t('history.clearTitle')}
              className="text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
            >
              <Trash2 className="h-4 w-4" />
            </Button>
          )}
        </div>
      </div>

      {loading && items.length === 0 ? (
        <HistoryLoadingSkeleton label={t('history.loading')} />
      ) : filteredItems.length === 0 ? (
        <div className="mt-6 rounded-2xl border bg-card shadow-sm">
          <EmptyState
            none={items.length === 0}
            title={
              items.length === 0 ? t('history.emptyTitleNone') : t('history.emptyTitleNoMatch')
            }
            desc={items.length === 0 ? t('history.emptyDescNone') : t('history.emptyDescNoMatch')}
          />
        </div>
      ) : (
        <div className="mt-6 grid items-start gap-4 lg:grid-cols-[minmax(0,1fr)_332px]">
          {/* 列表（虚拟窗口：只渲染视口 ± overscan 行） */}
          <div ref={listRef} className="flex flex-col">
            <div style={{ height: visibleWindow.topSpacer }} aria-hidden />
            {visibleRows.map((row) =>
              row.kind === 'header' ? (
                <div
                  key={row.key}
                  ref={measureRef(row.key)}
                  className={cn(row.first ? 'pb-2.5' : 'pb-2.5 pt-5')}
                >
                  <div className="flex items-center gap-2.5">
                    <span className="font-display text-sm font-semibold text-foreground">
                      {row.label}
                    </span>
                    <span className="text-[11px] text-muted-foreground">{row.weekday}</span>
                    <span className="ml-auto font-mono text-[11px] text-muted-foreground">
                      {t('history.groupCount', {
                        count: row.count,
                        formattedCount: formatNumber(row.count),
                      })}
                    </span>
                  </div>
                </div>
              ) : (
                <div
                  key={row.key}
                  ref={measureRef(row.key)}
                  className={row.padBottom ? 'pb-2' : undefined}
                >
                  <HistoryRow
                    item={row.item}
                    selected={selectedId === row.item.id}
                    time={formatTime(row.item.timestamp)}
                    charLabel={formatNumber(countCharacters(row.item.text))}
                    seconds={
                      row.item.duration && row.item.duration > 0
                        ? Math.max(1, Math.round(row.item.duration / 1000))
                        : null
                    }
                    onSelect={selectItem}
                    onCopy={copyToClipboard}
                    onDelete={requestDelete}
                    copyTitle={t('history.copyTitle')}
                    deleteTitle={t('history.deleteTitle')}
                    selectionLabel={t('history.selectionOriginal')}
                    secondsLabel={formatSecondsLabel}
                    charUnit={t('home.charUnit')}
                  />
                </div>
              ),
            )}
            <div style={{ height: visibleWindow.bottomSpacer }} aria-hidden />
          </div>

          {/* 详情 */}
          <DetailPane
            item={selected}
            copied={Boolean(selected && copiedDetailId === selected.id)}
            formatNumber={formatNumber}
            formatTime={formatTime}
            dateLabel={selected ? formatDateGroup(selected.timestamp) : ''}
            weekday={selected ? formatWeekday(selected.timestamp) : ''}
            onCopy={(text) => void copyToClipboard(text, selected?.id)}
            onDelete={requestDelete}
          />
        </div>
      )}

      {/* 破坏性操作确认框：删除单条 / 清空全部共用一套样式，Esc 与取消同样安全 */}
      <Dialog
        open={confirmTarget !== null}
        onOpenChange={(open) => !open && setConfirmTarget(null)}
      >
        <DialogContent className="sm:max-w-md" showCloseButton={false}>
          <DialogHeader>
            <DialogTitle>
              {confirmTarget?.kind === 'clear'
                ? t('history.clearConfirmTitle')
                : t('history.deleteConfirmTitle')}
            </DialogTitle>
            <DialogDescription>
              {confirmTarget?.kind === 'clear'
                ? t('history.clearConfirm')
                : t('history.deleteConfirm')}
            </DialogDescription>
          </DialogHeader>
          {confirmTarget?.kind === 'delete' && confirmTarget.item.text ? (
            <p className="line-clamp-2 rounded-lg border bg-secondary/50 px-3 py-2 text-[13px] leading-relaxed text-muted-foreground">
              {confirmTarget.item.text}
            </p>
          ) : null}
          <DialogFooter>
            <Button variant="outline" size="sm" onClick={() => setConfirmTarget(null)}>
              {t('history.dialogCancel')}
            </Button>
            <Button
              variant="destructive"
              size="sm"
              onClick={confirmDestructive}
              className="cursor-pointer"
            >
              {confirmTarget?.kind === 'clear' ? t('history.clearTitle') : t('history.deleteTitle')}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  )
}

function HistoryLoadingSkeleton({ label }: { label: string }) {
  return (
    <div
      role="status"
      aria-label={label}
      className="mt-6 grid items-start gap-4 lg:grid-cols-[minmax(0,1fr)_332px]"
    >
      <div className="flex flex-col gap-2.5">
        <div className="h-5 w-24 animate-pulse rounded-md bg-muted/60" />
        {[0, 1, 2].map((idx) => (
          <div key={idx} className="rounded-xl border bg-card p-3.5 shadow-xs">
            <div className="flex gap-3">
              <div className="h-9 w-9 shrink-0 animate-pulse rounded-[10px] bg-muted/70" />
              <div className="min-w-0 flex-1 space-y-2">
                <div className="h-4 w-4/5 animate-pulse rounded bg-muted/70" />
                <div className="h-3 w-2/5 animate-pulse rounded bg-muted/50" />
              </div>
            </div>
          </div>
        ))}
      </div>
      <div className="rounded-2xl border bg-card p-5 shadow-sm">
        <div className="h-[34px] w-32 animate-pulse rounded bg-muted/60" />
        <div className="mt-4 space-y-2.5">
          <div className="h-4 w-full animate-pulse rounded bg-muted/60" />
          <div className="h-4 w-5/6 animate-pulse rounded bg-muted/50" />
          <div className="h-4 w-2/3 animate-pulse rounded bg-muted/40" />
        </div>
      </div>
    </div>
  )
}

function EmptyState({ none, title, desc }: { none: boolean; title: string; desc: string }) {
  return (
    <div className="flex flex-col items-center justify-center px-5 py-16 text-center">
      <div className="mb-5 grid h-[72px] w-[72px] place-items-center rounded-[22px] bg-accent text-accent-foreground">
        {none ? <Mic className="h-8 w-8" /> : <Search className="h-8 w-8" />}
      </div>
      <h3 className="text-base font-semibold text-foreground">{title}</h3>
      <p className="mt-2 max-w-[280px] text-sm leading-relaxed text-muted-foreground">{desc}</p>
    </div>
  )
}

interface HistoryRowProps {
  item: HistoryItem
  selected: boolean
  time: string
  charLabel: string
  seconds: number | null
  onSelect: (id: string) => void
  onCopy: (text: string) => void
  onDelete: (item: HistoryItem) => void
  copyTitle: string
  deleteTitle: string
  selectionLabel: string
  secondsLabel: (count: number) => string
  charUnit: string
}

const HistoryRow = React.memo(
  ({
    item,
    selected,
    time,
    charLabel,
    seconds,
    onSelect,
    onCopy,
    onDelete,
    copyTitle,
    deleteTitle,
    selectionLabel,
    secondsLabel,
    charUnit,
  }: HistoryRowProps) => {
    const handleSelect = React.useCallback(() => onSelect(item.id), [item.id, onSelect])
    const handleCopy = React.useCallback(() => onCopy(item.text), [item.text, onCopy])
    const handleDelete = React.useCallback(() => onDelete(item), [item, onDelete])
    // 选区动作替换前的原文快照：无录音时长，时长 chip 换成来源徽标。
    const isSelection = item.source === 'selection'

    return (
      <div
        data-history-row="true"
        onClick={handleSelect}
        /* 行本体可聚焦可键盘激活：此前 div onClick 对键盘用户完全不可达（0.19 审计） */
        role="button"
        tabIndex={0}
        aria-pressed={selected}
        onKeyDown={(e) => {
          if (e.key === 'Enter' || e.key === ' ') {
            e.preventDefault()
            handleSelect()
          }
        }}
        className={cn(
          'vk-history-row group relative flex cursor-pointer gap-3 rounded-xl border bg-card p-3.5 shadow-sm transition-[border-color,box-shadow,transform] focus-visible:ring-3 focus-visible:ring-primary/30 hover:-translate-y-px hover:shadow-md',
          selected
            ? 'border-primary ring-3 ring-primary/15'
            : 'border-transparent hover:border-border',
        )}
      >
        <div className="grid h-9 w-9 shrink-0 place-items-center rounded-[10px] bg-accent text-accent-foreground">
          {isSelection ? (
            <Type className="h-[17px] w-[17px]" />
          ) : (
            <Mic className="h-[17px] w-[17px]" />
          )}
        </div>
        <div className="min-w-0 flex-1">
          <p className="line-clamp-2 text-[13.5px] leading-relaxed text-foreground">{item.text}</p>
          <div className="mt-2 flex items-center gap-2 text-[11px] text-muted-foreground">
            <span className="tnum inline-flex items-center gap-1.5 rounded-md bg-secondary px-2 py-0.5">
              <Clock className="h-3 w-3" />
              {time}
            </span>
            {isSelection ? (
              <span className="tnum inline-flex items-center gap-1.5 rounded-md bg-secondary px-2 py-0.5">
                <Type className="h-3 w-3" />
                {selectionLabel}
              </span>
            ) : seconds !== null ? (
              <span className="tnum inline-flex items-center gap-1.5 rounded-md bg-secondary px-2 py-0.5">
                <span className="h-3 w-6 text-primary">
                  <VoiceWave bars={7} active={false} />
                </span>
                {secondsLabel(seconds)}
              </span>
            ) : null}
            <span className="tnum inline-flex items-center gap-1.5 rounded-md bg-secondary px-2 py-0.5">
              <Type className="h-3 w-3" />
              {charLabel} {charUnit}
            </span>
          </div>
        </div>
        <div
          onClick={(e) => e.stopPropagation()}
          className="absolute right-2.5 top-2.5 flex gap-0.5 rounded-lg border bg-card p-0.5 opacity-0 shadow-md transition-opacity group-focus-within:opacity-100 group-hover:opacity-100"
        >
          <Button variant="ghost" size="icon-sm" title={copyTitle} onClick={handleCopy}>
            <Copy className="h-4 w-4" />
          </Button>
          <Button
            variant="ghost"
            size="icon-sm"
            title={deleteTitle}
            onClick={handleDelete}
            className="text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
          >
            <Trash2 className="h-4 w-4" />
          </Button>
        </div>
      </div>
    )
  },
)

HistoryRow.displayName = 'HistoryRow'

interface DetailPaneProps {
  item: HistoryItem | null
  copied: boolean
  formatNumber: (value: number) => string
  formatTime: (timestamp: number) => string
  dateLabel: string
  weekday: string
  onCopy: (text: string) => void
  onDelete: (item: HistoryItem) => void
}

function DetailPane({
  item,
  copied,
  formatNumber,
  formatTime,
  dateLabel,
  weekday,
  onCopy,
  onDelete,
}: DetailPaneProps) {
  const { t } = useTranslation()
  if (!item) {
    return (
      <div className="sticky top-0 flex flex-col items-center justify-center rounded-2xl border bg-card px-6 py-14 text-center shadow-sm">
        <div className="mb-4 grid h-[60px] w-[60px] place-items-center rounded-[20px] bg-accent text-accent-foreground">
          <Mic className="h-7 w-7" />
        </div>
        <p className="max-w-[220px] text-sm leading-relaxed text-muted-foreground">
          {t('history.detailPlaceholder')}
        </p>
      </div>
    )
  }

  const hasDuration = Boolean(item.duration && item.duration > 0)
  const seconds = hasDuration ? Math.max(1, Math.round((item.duration ?? 0) / 1000)) : null
  const chars = countCharacters(item.text)
  const cpm = seconds !== null && chars > 0 ? Math.round(chars / (seconds / 60)) : null
  // 选区原文：无录音时长 / 语速，展示来源徽标代替。
  const isSelection = item.source === 'selection'

  return (
    <div className="sticky top-3 flex max-h-[min(500px,calc(100vh-245px))] flex-col overflow-hidden rounded-2xl border bg-card shadow-sm">
      <div className="border-b bg-gradient-to-b from-accent/60 to-transparent px-5 pb-4 pt-5">
        <div className="mb-3.5 h-[34px] text-primary">
          <VoiceWave bars={48} active={false} />
        </div>
        <div className="font-display text-[19px] font-semibold text-foreground">
          {formatTime(item.timestamp)}
        </div>
        <div className="mt-0.5 text-xs text-muted-foreground">
          {dateLabel} · {weekday}
        </div>
      </div>
      <div className="vk-scroll overflow-y-auto px-5 py-4">
        <p className="text-sm leading-[1.8] text-foreground">{item.text}</p>
      </div>
      {isSelection ? (
        <div className="flex items-center gap-2 px-5 pb-4 text-[11px] text-muted-foreground">
          <span className="tnum inline-flex items-center gap-1.5 rounded-md bg-secondary px-2 py-0.5">
            <Type className="h-3 w-3" />
            {t('history.selectionOriginal')}
          </span>
          <span className="tnum inline-flex items-center gap-1.5 rounded-md bg-secondary px-2 py-0.5">
            <Type className="h-3 w-3" />
            {formatNumber(chars)} {t('home.charUnit')}
          </span>
        </div>
      ) : (
        <div className="grid grid-cols-3 gap-2 px-5 pb-4">
          <DetailStat value={formatNumber(chars)} label={t('history.detail.chars')} />
          <DetailStat
            value={seconds !== null ? `${seconds}s` : '—'}
            label={t('history.detail.duration')}
          />
          <DetailStat
            value={cpm !== null ? formatNumber(cpm) : '—'}
            label={t('history.detail.speed')}
          />
        </div>
      )}
      <div className="flex items-center gap-2 border-t px-5 py-3.5">
        <Button
          className={cn(
            'flex-1',
            copied && 'bg-success text-success-foreground hover:bg-success/90',
          )}
          size="sm"
          onClick={() => onCopy(item.text)}
        >
          {copied ? <Check className="h-4 w-4" /> : <Copy className="h-4 w-4" />}
          {copied ? t('hub.copied') : t('history.copyTitle')}
        </Button>
        <Button
          variant="ghost"
          size="icon-sm"
          title={t('history.deleteTitle')}
          onClick={() => onDelete(item)}
          className="text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
        >
          <Trash2 className="h-4 w-4" />
        </Button>
      </div>
    </div>
  )
}

function DetailStat({ value, label }: { value: string; label: string }) {
  return (
    <div className="rounded-lg bg-secondary px-1.5 py-2.5 text-center">
      <div className="tnum font-display text-[17px] font-semibold text-foreground">{value}</div>
      <div className="mt-0.5 text-[10.5px] text-muted-foreground">{label}</div>
    </div>
  )
}
